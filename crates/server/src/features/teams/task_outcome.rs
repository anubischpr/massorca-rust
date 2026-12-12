//! Latches a task's outcome from its agent session, and tells the Board when a linked session changes (decision 0072).
//! Only a Done the host can see latches; loss of contact never does. A Conference room reply run's end posts its answer
//! (decision 0122).

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use massorca_core_agents::{Agents, Change};
use massorca_core_store::{
    Store, StoreError, TaskOrigin, TaskOutcome, TaskRow, TeamRoomMessageRow, new_id, now_ms,
};
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::chat::{
    ApprovalState, ChatHistoryParams, ChatItemBody, ChatUpdate, NoticeLevel,
};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TASK_CHANGED, TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::terminals::{ExitReason, TerminalState};
use tokio::sync::broadcast::{Receiver, error::RecvError};

use crate::context::AppState;
use crate::shutdown::ShutdownSignal;

use super::room_quote::cut;
use super::room_reply_end::{ReplyEnd, reply_end, settle_reply};
use super::room_route;
use super::swarm_dispatch;
use super::swarm_route::{self, RoomLanguage};
use super::task_state::{Session, observed_outcome};
use super::{blocking_state, store_error};

const MAX_ROOM_OUTCOME_DETAIL_CHARS: usize = 360;
const MAX_FAILURE_ARCHIVE_TAIL_CHARS: usize = 240;

static POSTED_WAITING_APPROVALS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// Follows the agents domain until shutdown. It reads the sessions once at start, because a Done recorded while no
/// listener was attached never arrived, and again after a lag, because the events it missed are gone.
pub(crate) async fn follow_task_outcomes(
    state: Arc<AppState>,
    mut changes: Receiver<Change>,
    mut signal: ShutdownSignal,
) {
    resync(&state).await;
    loop {
        let received = tokio::select! {
            () = signal.wait() => return,
            received = changes.recv() => received,
        };
        match received {
            Ok(change) => react(&state, change).await,
            Err(RecvError::Lagged(_)) => resync(&state).await,
            Err(RecvError::Closed) => return,
        }
    }
}

/// Latches what one change shows, then tells the Board about the task its session is linked to.
async fn react(state: &Arc<AppState>, change: Change) {
    let (session_id, session_snapshot, outcome, end, route_end) = match change {
        Change::Updated(session) => {
            let outcome = session_outcome(&session);
            let end = reply_end(&session);
            let id = session.id.clone();
            (id, Some(*session), outcome, end.clone(), end)
        }
        Change::Forgotten(id) => (
            id,
            None,
            None,
            Some(ReplyEnd::Forgotten),
            Some(ReplyEnd::Forgotten),
        ),
        Change::Chat(chat) => {
            let has_pending_approval = chat.batch.updates.iter().any(|update| {
                matches!(
                    update,
                    ChatUpdate::Item { item }
                        if matches!(&item.body, ChatItemBody::Approval(a) if a.state == ApprovalState::Pending)
                )
            });
            if !has_pending_approval {
                return;
            }
            let session_id = chat.session;
            let posted = blocking_state(state, move |store, agents| {
                let Ok(session) = agents.show(&session_id) else {
                    return Ok(None);
                };
                let Some(team) = maybe_tell_waiting_approval(store, agents, &session)? else {
                    return Ok(None);
                };
                let task_id = store
                    .find_task_by_session(&session.id)
                    .map_err(store_error)?
                    .map(|t| t.id);
                Ok(Some((team, task_id)))
            })
            .await;
            if let Ok(Some((team, task_id))) = posted {
                if let Some(tid) = task_id {
                    publish_task(state, &tid);
                }
                publish_room(state, team.clone());
                publish_swarm(state, team);
            }
            return;
        }
        Change::Account(_) | Change::Models(_) | Change::Queue(_) | Change::SwarmChanged(_) => {
            return;
        }
    };
    let route_session = session_id.clone();
    let linked = blocking_state(state, move |store, agents| {
        let replied = match &end {
            Some(end) => settle_reply(store, agents, &session_id, end)?,
            None => None,
        };
        if replied.is_some()
            && session_snapshot
                .as_ref()
                .is_some_and(|s| s.execution.state == TerminalState::Exited)
        {
            let _ = agents.release(&session_id);
        }
        let mut linked = latch_linked_with(
            store,
            Some(agents),
            &session_id,
            session_snapshot.as_ref(),
            outcome,
        )
        .map_err(store_error)?;
        if let Some(session) = session_snapshot.as_ref()
            && outcome.is_none()
            && let Some(team) = maybe_tell_waiting_approval(store, agents, session)?
        {
            match linked.as_mut() {
                Some(entry) => {
                    if entry.room_team.is_none() {
                        entry.room_team = Some(team.clone());
                    }
                    if entry.swarm_team.is_none() {
                        entry.swarm_team = Some(team);
                    }
                }
                None => {
                    if let Some(task) = store
                        .find_task_by_session(&session_id)
                        .map_err(store_error)?
                    {
                        linked = Some(Linked {
                            task_id: task.id,
                            room_team: Some(team.clone()),
                            swarm_team: Some(team),
                            latched_outcome: None,
                        });
                    }
                }
            }
        }
        Ok((linked, replied))
    })
    .await;
    match linked {
        Ok((linked, replied)) => {
            if let Some(linked) = linked {
                publish_linked(state, &linked);
                if let Some(latched) = linked.latched_outcome {
                    swarm_dispatch::handle_task_outcome_settled(state, linked.task_id, latched)
                        .await;
                }
            }
            if let Some(team) = replied {
                publish_room(state, team);
            }
        }
        Err(error) => report(&error),
    }
    // A routing query's run that ended places its room line (AUTO-13 / Swarm).
    if let Some(end) = route_end {
        room_route::settle(state, route_session.clone(), end.clone()).await;
        swarm_route::settle(state, route_session, end).await;
    }
}

/// Latches every session the agents domain lists now, and tells the Board about each linked task.
async fn resync(state: &Arc<AppState>) {
    let linked = blocking_state(state, |store, agents| {
        let sessions = agents.list(None).map_err(ErrorBody::from)?;
        let (mut linked, mut replied) = (Vec::new(), Vec::new());
        let routed = room_route::ended_routes(store, &sessions)?;
        let stale = room_route::stale_routes(store, &sessions, now_ms())?;
        for session in &sessions {
            if let Some(end) = reply_end(session) {
                replied.extend(settle_reply(store, agents, &session.id, &end)?);
            }
            let outcome = session_outcome(session);
            if let Some(mut entry) =
                latch_linked_with(store, Some(agents), &session.id, Some(session), outcome)
                    .map_err(store_error)?
            {
                if outcome.is_none()
                    && let Some(team) = maybe_tell_waiting_approval(store, agents, session)?
                {
                    if entry.room_team.is_none() {
                        entry.room_team = Some(team.clone());
                    }
                    if entry.swarm_team.is_none() {
                        entry.swarm_team = Some(team);
                    }
                }
                linked.push(entry);
            }
        }
        Ok((linked, replied, routed, stale))
    })
    .await;
    match linked {
        Ok((linked, replied, routed, stale)) => {
            for item in linked {
                publish_linked(state, &item);
                if let Some(latched) = item.latched_outcome {
                    swarm_dispatch::handle_task_outcome_settled(state, item.task_id, latched).await;
                }
            }
            replied
                .into_iter()
                .for_each(|team| publish_room(state, team));
            for (session, end) in routed {
                room_route::settle(state, session, end).await;
            }
            // Routes a crash or a forgotten run left open get a choice card (AUTO-13).
            room_route::sweep(state, stale).await;
        }
        Err(error) => report(&error),
    }
}

/// The task a session change reached, and the team whose room or swarm heard about it.
struct Linked {
    task_id: String,
    room_team: Option<String>,
    swarm_team: Option<String>,
    latched_outcome: Option<TaskOutcome>,
}

/// Latches `outcome` into the task linked to `session_id`, if there is one, and returns that task. A latched outcome
/// is kept, so a later change of the same session changes nothing. A room task's latch is told in its room by its bot.
#[cfg_attr(not(test), allow(dead_code))]
fn latch_linked(
    store: &Store,
    session_id: &str,
    outcome: Option<TaskOutcome>,
) -> Result<Option<Linked>, StoreError> {
    latch_linked_with(store, None, session_id, None, outcome)
}

fn latch_linked_with(
    store: &Store,
    agents: Option<&Agents>,
    session_id: &str,
    session: Option<&AgentSession>,
    outcome: Option<TaskOutcome>,
) -> Result<Option<Linked>, StoreError> {
    let Some(task) = store.find_task_by_session(session_id)? else {
        return Ok(None);
    };
    let mut room_team = None;
    let mut latched_outcome = None;
    if let Some(outcome) = outcome
        && store.latch_task_outcome(&task.id, session_id, outcome, now_ms())?
    {
        room_team = tell_room_with(store, agents, &task, session, outcome)?;
        latched_outcome = Some(outcome);
        if task.origin == TaskOrigin::Room
            && let Some(agents) = agents
        {
            let exited = session
                .map(|s| s.execution.state == TerminalState::Exited)
                .unwrap_or_else(|| {
                    agents
                        .show(session_id)
                        .ok()
                        .is_some_and(|s| s.execution.state == TerminalState::Exited)
                });
            if exited {
                let _ = agents.release(session_id);
            }
        }
    }
    Ok(Some(Linked {
        task_id: task.id,
        room_team,
        swarm_team: None,
        latched_outcome,
    }))
}

fn session_outcome(session: &AgentSession) -> Option<TaskOutcome> {
    if let Some(outcome) = observed_outcome(session) {
        return Some(outcome);
    }
    if session.execution.state != TerminalState::Exited {
        return None;
    }
    Some(match session.execution.exit.as_ref() {
        Some(exit) if matches!(exit.reason, ExitReason::Killed | ExitReason::ServiceStopped) => {
            TaskOutcome::Cancelled
        }
        Some(exit)
            if exit.reason == ExitReason::HostLost
                || exit.code.is_some_and(|code| code != 0)
                || exit.signal.is_some() =>
        {
            TaskOutcome::Failure
        }
        _ => TaskOutcome::Interrupted,
    })
}

fn tell_room_with(
    store: &Store,
    agents: Option<&Agents>,
    task: &TaskRow,
    session: Option<&AgentSession>,
    outcome: TaskOutcome,
) -> Result<Option<String>, StoreError> {
    // A delegated child reports to its room as a room task does (decision 0128).
    if task.origin != TaskOrigin::Room && store.task_delegation_parent(&task.id)?.is_none() {
        return Ok(None);
    }
    let lang = task_room_language(store, task);
    let attribution = swarm_dispatch::task_reassignment_attribution(store, &task.id)?;
    let base_header = format!("{}: {}", outcome_word_for(outcome, lang), task.title);
    let header = match &attribution {
        Some((initial, actor)) => format!("{base_header} ({initial} → {actor})"),
        None => base_header,
    };
    let is_swarm_task = store.find_team_mission_task_by_task(&task.id)?.is_some();
    let channel = if is_swarm_task {
        super::room::CHANNEL_SWARM_BOARD
    } else {
        super::room::CHANNEL_CONFERENCE
    };
    let detail = extract_task_outcome_summary(agents, task, session, outcome, lang);
    let truncated = detail
        .as_ref()
        .is_some_and(|(_, was_truncated)| *was_truncated);
    let is_swarm_worker_failure =
        task.bot_id.is_none() && matches!(outcome, TaskOutcome::Failure | TaskOutcome::Interrupted);
    let prefix = if is_swarm_worker_failure {
        "@Coordinator [blocked] "
    } else {
        ""
    };
    let text = match detail {
        Some((body, _)) if !body.trim().is_empty() => {
            format!("{prefix}{header}\n\n{}", body.trim())
        }
        _ => format!("{prefix}{header}"),
    };
    let msg_id = new_id();
    store.insert_team_room_message(&TeamRoomMessageRow {
        id: msg_id.clone(),
        team_id: task.team_id.clone(),
        author: "bot".to_owned(),
        bot_id: task.bot_id.clone(),
        text,
        task_id: Some(task.id.clone()),
        routine_id: None,
        card: None,
        card_answer: None,
        reply_to: None,
        reply_bot_id: None,
        reply_session: None,
        reply_state: None,
        origin_team_id: None,
        source_team_name: None,
        channel: channel.to_owned(),
        truncated,
        session_id: task.session_id.clone(),
        created_at: now_ms(),
    })?;
    attach_worker_sender(store, task, msg_id)?;
    Ok(Some(task.team_id.clone()))
}

fn attach_worker_sender(store: &Store, task: &TaskRow, msg_id: String) -> Result<(), StoreError> {
    if task.bot_id.is_none()
        && let Some(mt) = store.find_team_mission_task_by_task(&task.id)?
        && let Some(worker_id) = mt.worker_id
        && let Some(worker) = store.get_team_swarm_worker(&worker_id)?
    {
        store.insert_team_room_swarm_sender(&massorca_core_store::TeamRoomSwarmSenderRow {
            message_id: msg_id,
            sender_kind: "worker".to_owned(),
            sender_id: Some(worker.id),
            sender_name: worker.name,
            character: worker.character,
        })?;
    }
    Ok(())
}

fn task_room_language(store: &Store, task: &TaskRow) -> RoomLanguage {
    if let Ok(Some(mt)) = store.find_team_mission_task_by_task(&task.id)
        && let Ok(Some(mission)) = store.get_team_mission(&mt.mission_id)
    {
        if let Some(msg_id) = mission.room_message_id.as_deref()
            && let Ok(Some(msg)) = store.get_team_room_message(msg_id)
        {
            return RoomLanguage::from_text(&msg.text);
        }
        let goal_lang = RoomLanguage::from_text(&mission.goal);
        if goal_lang != RoomLanguage::English {
            return goal_lang;
        }
    }
    let body_lang = RoomLanguage::from_text(&format!("{} {}", task.title, task.body));
    if body_lang != RoomLanguage::English {
        return body_lang;
    }
    RoomLanguage::from_team_room(store, &task.team_id, None)
}

fn outcome_word_for(outcome: TaskOutcome, lang: RoomLanguage) -> &'static str {
    match lang {
        RoomLanguage::English => outcome_word(outcome),
        RoomLanguage::Spanish => match outcome {
            TaskOutcome::Success => "Completada",
            TaskOutcome::Failure => "Bloqueada",
            TaskOutcome::Cancelled => "Detenida",
            TaskOutcome::Interrupted => "Interrumpida",
        },
    }
}

pub(super) fn extract_task_outcome_detail(
    agents: Option<&Agents>,
    task: &TaskRow,
    session: Option<&AgentSession>,
    outcome: TaskOutcome,
    lang: RoomLanguage,
) -> Option<String> {
    extract_task_outcome_summary(agents, task, session, outcome, lang).map(|(text, _)| text)
}

pub(super) fn extract_task_outcome_summary(
    agents: Option<&Agents>,
    task: &TaskRow,
    session: Option<&AgentSession>,
    outcome: TaskOutcome,
    lang: RoomLanguage,
) -> Option<(String, bool)> {
    let loaded_session = session
        .cloned()
        .or_else(|| agents.and_then(|a| task.session_id.as_deref().and_then(|id| a.show(id).ok())));
    if let Some(result) = loaded_session
        .as_ref()
        .and_then(|s| s.result.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(summarize_outcome_detail(
            result,
            MAX_ROOM_OUTCOME_DETAIL_CHARS,
        ));
    }

    if let Some(agents) = agents
        && let Some(session_id) = task
            .session_id
            .as_deref()
            .or_else(|| loaded_session.as_ref().map(|s| s.id.as_str()))
        && let Ok(page) = agents.chat_history(&ChatHistoryParams {
            session: session_id.to_owned(),
            before: None,
            limit: Some(50),
        })
    {
        let assistant_text = page.items.iter().rev().find_map(|item| match &item.body {
            ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                Some(text.trim().to_owned())
            }
            _ => None,
        });
        if outcome == TaskOutcome::Success {
            if let Some(text) = assistant_text {
                return Some(summarize_outcome_detail(
                    &text,
                    MAX_ROOM_OUTCOME_DETAIL_CHARS,
                ));
            }
        } else {
            let notice_text = page.items.iter().rev().find_map(|item| match &item.body {
                ChatItemBody::Notice { level, text }
                    if matches!(level, NoticeLevel::Error | NoticeLevel::Warning)
                        && !text.trim().is_empty() =>
                {
                    Some(text.trim().to_owned())
                }
                _ => None,
            });
            if let Some(reason) = notice_text.or(assistant_text) {
                return Some(summarize_outcome_detail(
                    &reason,
                    MAX_ROOM_OUTCOME_DETAIL_CHARS,
                ));
            }
        }
    }

    if outcome == TaskOutcome::Success {
        return None;
    }

    let captured_output = agents.and_then(|a| {
        task.session_id
            .as_deref()
            .or_else(|| loaded_session.as_ref().map(|s| s.id.as_str()))
            .and_then(|session_id| a.exit_output(session_id).ok().flatten())
            .map(|archive| clean_archive_tail(&archive.text))
            .filter(|tail| !tail.is_empty())
    });

    let mut truncated = false;
    let mut msg = if let Some(err) = task
        .error
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let (summary, cut_err) = summarize_outcome_detail(err, MAX_ROOM_OUTCOME_DETAIL_CHARS);
        truncated |= cut_err;
        summary
    } else if let Some(exit) = loaded_session
        .as_ref()
        .and_then(|s| s.execution.exit.as_ref())
    {
        match (lang, exit.code, exit.signal.as_deref()) {
            (RoomLanguage::English, Some(code), _) => {
                format!("Worker exited before completing the task (exit code {code}).")
            }
            (RoomLanguage::Spanish, Some(code), _) => {
                format!("El worker terminó antes de completar la tarea (código de salida {code}).")
            }
            (RoomLanguage::English, None, Some(signal)) => {
                format!("Worker stopped on signal {signal} before completing the task.")
            }
            (RoomLanguage::Spanish, None, Some(signal)) => {
                format!("El worker se detuvo por señal {signal} antes de completar la tarea.")
            }
            (RoomLanguage::English, None, None) => {
                "Worker stopped before reporting a final answer.".to_owned()
            }
            (RoomLanguage::Spanish, None, None) => {
                "El worker se detuvo antes de reportar una respuesta final.".to_owned()
            }
        }
    } else {
        match lang {
            RoomLanguage::English => "Worker failed before reporting a final answer.".to_owned(),
            RoomLanguage::Spanish => {
                "El worker falló antes de reportar una respuesta final.".to_owned()
            }
        }
    };

    if let Some(tail) = captured_output
        && !msg.contains(&tail)
    {
        msg.push('\n');
        let (tail_summary, cut_tail) =
            summarize_outcome_detail(&tail, MAX_FAILURE_ARCHIVE_TAIL_CHARS);
        truncated |= cut_tail;
        msg.push_str(&tail_summary);
    }
    if task.error.is_some()
        && let Some(code) = loaded_session
            .as_ref()
            .and_then(|s| s.execution.exit.as_ref())
            .and_then(|e| e.code)
        && !msg.contains(&code.to_string())
    {
        msg.push_str(&match lang {
            RoomLanguage::English => format!(" (exit code {code})"),
            RoomLanguage::Spanish => format!(" (código de salida {code})"),
        });
    }
    Some((msg, truncated))
}

/// Condenses `text` into a clean concise summary bounded to `max_chars` without blind mid-word cuts.
/// Returns `(summary, was_truncated)`.
fn summarize_outcome_detail(text: &str, max_chars: usize) -> (String, bool) {
    let normalized = text.replace("\r\n", "\n");
    let mut collapsed = String::with_capacity(normalized.len());
    let mut blank_run = 0usize;
    for line in normalized.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run == 1 && !collapsed.is_empty() {
                collapsed.push('\n');
            }
        } else {
            if !collapsed.is_empty() {
                collapsed.push('\n');
            }
            collapsed.push_str(trimmed);
            blank_run = 0;
        }
    }
    let clean = collapsed.trim();
    if clean.chars().count() <= max_chars {
        return (clean.to_owned(), false);
    }
    let limit = max_chars.saturating_sub(1);
    let prefix: String = clean.chars().take(limit).collect();
    let min_keep = limit / 2;
    let boundary = prefix
        .rfind("\n\n")
        .or_else(|| prefix.rfind('\n'))
        .or_else(|| {
            [". ", "! ", "? "]
                .iter()
                .filter_map(|pat| prefix.rfind(pat).map(|idx| idx + 1))
                .max()
        })
        .filter(|&idx| prefix[..idx].chars().count() >= min_keep)
        .or_else(|| {
            prefix
                .rfind(char::is_whitespace)
                .filter(|&idx| prefix[..idx].chars().count() >= min_keep / 2)
        });
    let kept = match boundary {
        Some(idx) => prefix[..idx].trim_end(),
        None => prefix.trim_end(),
    };
    (format!("{kept}…"), true)
}

fn clean_archive_tail(raw: &str) -> String {
    let mut out = String::new();
    let mut in_escape = false;
    for ch in raw.chars() {
        if ch == '\x1b' {
            in_escape = true;
            continue;
        }
        if in_escape {
            if ch.is_ascii_alphabetic() || ch == '\x07' {
                in_escape = false;
            }
            continue;
        }
        if ch == '\r' || ch == '\n' || !ch.is_control() {
            out.push(ch);
        }
    }
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(4);
    lines[start..].join("\n")
}

pub(super) fn maybe_tell_waiting_approval(
    store: &Store,
    agents: &Agents,
    session: &AgentSession,
) -> Result<Option<String>, ErrorBody> {
    let Some(approval) = super::task_state::pending_approval(agents, session) else {
        return Ok(None);
    };
    let Some(task) = store
        .find_task_by_session(&session.id)
        .map_err(store_error)?
    else {
        return Ok(None);
    };
    let mission_task = store
        .find_team_mission_task_by_task(&task.id)
        .map_err(store_error)?;
    if task.outcome.is_some()
        || (mission_task.is_none()
            && task.origin != TaskOrigin::Room
            && store
                .task_delegation_parent(&task.id)
                .map_err(store_error)?
                .is_none())
    {
        return Ok(None);
    }
    let key = format!("{}:{}", session.id, approval.request_id);
    {
        let mut posted = POSTED_WAITING_APPROVALS
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !posted.insert(key) {
            return Ok(None);
        }
    }
    let actor_name = if let Some(bot_id) = task.bot_id.as_deref() {
        store
            .get_bot(bot_id)
            .map_err(store_error)?
            .map(|b| b.name)
            .unwrap_or_else(|| "bot".to_owned())
    } else if let Some(worker_id) = mission_task.as_ref().and_then(|mt| mt.worker_id.as_deref()) {
        store
            .get_team_swarm_worker(worker_id)
            .map_err(store_error)?
            .map(|w| w.name)
            .unwrap_or_else(|| "worker".to_owned())
    } else {
        "worker".to_owned()
    };
    let lang = task_room_language(store, &task);
    let summary = cut(approval.input_summary.trim(), 180);
    let detail_part = if summary.is_empty() {
        String::new()
    } else {
        format!(" ({summary})")
    };
    let text = match lang {
        RoomLanguage::English => format!(
            "@{actor_name} needs approval for `{}`{detail_part} — task `{}` · session `{}`.",
            approval.tool, task.id, session.id
        ),
        RoomLanguage::Spanish => format!(
            "@{actor_name} necesita aprobación para `{}`{detail_part} — tarea `{}` · sesión `{}`.",
            approval.tool, task.id, session.id
        ),
    };
    let now = now_ms();
    for channel in [
        super::room::CHANNEL_CONFERENCE,
        super::room::CHANNEL_SWARM_BOARD,
    ] {
        let msg_id = new_id();
        store
            .insert_team_room_message(&TeamRoomMessageRow {
                id: msg_id.clone(),
                team_id: task.team_id.clone(),
                author: "bot".to_owned(),
                bot_id: task.bot_id.clone(),
                text: text.clone(),
                task_id: Some(task.id.clone()),
                routine_id: None,
                card: None,
                card_answer: None,
                reply_to: None,
                reply_bot_id: None,
                reply_session: None,
                reply_state: None,
                origin_team_id: None,
                source_team_name: None,
                channel: channel.to_owned(),
                truncated: false,
                session_id: Some(session.id.clone()),
                created_at: now,
            })
            .map_err(store_error)?;
        attach_worker_sender(store, &task, msg_id).map_err(store_error)?;
    }
    Ok(Some(task.team_id))
}

/// The word a room line opens with for a latched outcome, as the Board's card states read.
pub(super) fn outcome_word(outcome: TaskOutcome) -> &'static str {
    match outcome {
        TaskOutcome::Success => "Done",
        TaskOutcome::Failure => "Stuck",
        TaskOutcome::Cancelled => "Stopped",
        TaskOutcome::Interrupted => "Interrupted",
    }
}

fn publish_linked(state: &AppState, linked: &Linked) {
    publish_task(state, &linked.task_id);
    if let Some(team) = &linked.room_team {
        publish_room(state, team.clone());
    }
    if let Some(team) = &linked.swarm_team {
        publish_swarm(state, team.clone());
    }
}

fn publish_room(state: &AppState, team: String) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
        id: team,
    });
}

fn publish_swarm(state: &AppState, team: String) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
        id: team,
    });
}

/// Latches the outcome a loaded session already shows into `task`, which was just linked to it. The listener finds a
/// task by its session, so a Done that landed before the link would never latch otherwise. Returns whether it latched,
/// and the team whose room heard about it.
pub(crate) fn latch_at_link_with(
    store: &Store,
    agents: Option<&Agents>,
    task: &TaskRow,
    session: &Session,
) -> Result<(bool, Option<String>), StoreError> {
    let Session::Known(session) = session else {
        return Ok((false, None));
    };
    let Some(outcome) = session_outcome(session) else {
        return Ok((false, None));
    };
    if !store.latch_task_outcome(&task.id, &session.id, outcome, now_ms())? {
        return Ok((false, None));
    }
    Ok((
        true,
        tell_room_with(store, agents, task, Some(session), outcome)?,
    ))
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn latch_at_link(
    store: &Store,
    task: &TaskRow,
    session: &Session,
) -> Result<(bool, Option<String>), StoreError> {
    latch_at_link_with(store, None, task, session)
}

fn publish_task(state: &AppState, task_id: &str) {
    state.events.publish(ChangeEvent {
        topic: TOPIC_TASK_CHANGED.to_owned(),
        id: task_id.to_owned(),
    });
}

fn report(error: &ErrorBody) {
    tracing::warn!(
        code = %error.code,
        "the task outcome listener could not read or latch a task: {}",
        error.message
    );
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{
        Store, TaskOrigin, TaskOutcome, TaskRow, TeamRoomMessageRow, TeamRow, new_id, now_ms,
    };
    use massorca_protocol::methods::agents::{
        Activity, ActivitySource, ActivityState, AgentSession, Execution, Outcome,
    };
    use massorca_protocol::methods::terminals::{ExitReason, TerminalState};

    use super::{Session, latch_at_link, latch_linked};

    fn store_with_task(session_id: &str) -> (Store, TaskRow) {
        store_with_origin(session_id, TaskOrigin::Cli)
    }

    fn store_with_origin(session_id: &str, origin: TaskOrigin) -> (Store, TaskRow) {
        let store = Store::open_in_memory().expect("in-memory store opens");
        let team = TeamRow {
            id: new_id(),
            name: "alpha".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: now_ms(),
        };
        store.insert_team(&team).expect("team");
        let task = TaskRow {
            id: new_id(),
            team_id: team.id,
            project_id: None,
            bot_id: None,
            title: "parse".to_owned(),
            body: String::new(),
            origin,
            session_id: Some(session_id.to_owned()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_task(&task).expect("task");
        (store, task)
    }

    fn session(
        id: &str,
        execution: TerminalState,
        state: ActivityState,
        outcome: Option<Outcome>,
    ) -> Session {
        Session::Known(Box::new(AgentSession {
            id: id.to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "w1".to_owned(),
            created_at_ms: 1,
            execution: Execution {
                state: execution,
                exit: None,
            },
            activity: Some(Activity {
                state,
                outcome,
                source: ActivitySource::Hook,
                at_ms: 2,
                seen_at_ms: None,
            }),
            ..Default::default()
        }))
    }

    fn latched(store: &Store, task: &TaskRow) -> Option<TaskOutcome> {
        store
            .get_task(&task.id)
            .expect("store reads")
            .expect("task")
            .outcome
    }

    #[test]
    fn a_session_linked_after_it_finished_latches_the_done_it_shows() {
        let (store, task) = store_with_task("session-1");
        let finished = session(
            "session-1",
            TerminalState::Live,
            ActivityState::Done,
            Some(Outcome::Success),
        );
        assert!(latch_at_link(&store, &task, &finished).unwrap().0);
        assert_eq!(latched(&store, &task), Some(TaskOutcome::Success));
    }

    #[test]
    fn a_room_task_finished_before_its_link_still_tells_its_room() {
        let (store, task) = store_with_origin("session-1", TaskOrigin::Room);
        let finished = session(
            "session-1",
            TerminalState::Live,
            ActivityState::Done,
            Some(Outcome::Success),
        );
        let (did_latch, room) = latch_at_link(&store, &task, &finished).unwrap();
        assert!(did_latch);
        assert_eq!(room.as_deref(), Some(task.team_id.as_str()));
        // The listener's later change of the same session posts nothing more.
        let again = latch_linked(&store, "session-1", Some(TaskOutcome::Success))
            .unwrap()
            .expect("the task is linked");
        assert_eq!(again.room_team, None);
        let texts: Vec<String> = store
            .list_team_room(&task.team_id, None)
            .unwrap()
            .into_iter()
            .map(|line| line.text)
            .collect();
        assert_eq!(texts, ["Done: parse"]);
    }

    #[test]
    fn a_run_the_host_cannot_see_or_a_turn_still_running_latches_nothing_at_the_link() {
        let (store, task) = store_with_task("session-1");
        let unverifiable = session(
            "session-1",
            TerminalState::Unverifiable,
            ActivityState::Done,
            Some(Outcome::Failure),
        );
        let working = session(
            "session-1",
            TerminalState::Live,
            ActivityState::Working,
            None,
        );
        assert!(!latch_at_link(&store, &task, &unverifiable).unwrap().0);
        assert!(!latch_at_link(&store, &task, &working).unwrap().0);
        assert!(!latch_at_link(&store, &task, &Session::Forgotten).unwrap().0);
        assert_eq!(latched(&store, &task), None);
    }

    #[test]
    fn a_change_latches_only_the_task_its_session_is_linked_to_and_keeps_the_first_outcome() {
        let (store, task) = store_with_task("session-1");
        let linked = |session: &str, outcome| {
            latch_linked(&store, session, Some(outcome))
                .unwrap()
                .map(|linked| linked.task_id)
        };
        assert_eq!(linked("session-9", TaskOutcome::Failure), None);
        assert_eq!(
            linked("session-1", TaskOutcome::Failure),
            Some(task.id.clone())
        );
        assert_eq!(latched(&store, &task), Some(TaskOutcome::Failure));

        // The task is still named by its session, and the outcome it latched first stands.
        assert_eq!(
            linked("session-1", TaskOutcome::Success),
            Some(task.id.clone())
        );
        assert_eq!(latched(&store, &task), Some(TaskOutcome::Failure));
        assert!(
            store
                .list_team_room(&task.team_id, None)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_room_task_tells_its_room_once_when_its_outcome_latches() {
        let (store, task) = store_with_origin("session-1", TaskOrigin::Room);
        let first = latch_linked(&store, "session-1", Some(TaskOutcome::Success))
            .unwrap()
            .expect("the task is linked");
        assert_eq!(first.room_team.as_deref(), Some(task.team_id.as_str()));
        let again = latch_linked(&store, "session-1", Some(TaskOutcome::Success))
            .unwrap()
            .expect("the task is linked");
        assert_eq!(again.room_team, None, "a kept outcome is not told again");
        let room = store.list_team_room(&task.team_id, None).unwrap();
        let texts: Vec<&str> = room.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["Done: parse"]);
        assert_eq!(room[0].task_id.as_deref(), Some(task.id.as_str()));
    }

    #[test]
    fn premature_exit_latches_failure_and_posts_exit_reason_in_room() {
        let (store, task) = store_with_origin("session-exit", TaskOrigin::Room);
        let exited = AgentSession {
            id: "session-exit".to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "w1".to_owned(),
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Exited,
                exit: Some(massorca_protocol::methods::terminals::TerminalExit {
                    code: Some(1),
                    signal: None,
                    reason: ExitReason::Exited,
                    at_ms: 2,
                }),
            },
            activity: None,
            ..Default::default()
        };
        assert_eq!(super::session_outcome(&exited), Some(TaskOutcome::Failure));

        let (did_latch, room) =
            super::latch_at_link_with(&store, None, &task, &Session::Known(Box::new(exited)))
                .unwrap();
        assert!(did_latch);
        assert_eq!(room.as_deref(), Some(task.team_id.as_str()));
        assert_eq!(latched(&store, &task), Some(TaskOutcome::Failure));

        let messages = store.list_team_room(&task.team_id, None).unwrap();
        assert_eq!(messages.len(), 1);
        assert!(
            messages[0].text.contains("Stuck: parse") && messages[0].text.contains("exit code 1"),
            "{}",
            messages[0].text
        );
    }

    #[test]
    fn spanish_room_outcome_posts_session_result_text() {
        let store = Store::open_in_memory().expect("in-memory store");
        let team = TeamRow {
            id: new_id(),
            name: "alpha-es".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: now_ms(),
        };
        store.insert_team(&team).expect("team");
        store
            .insert_team_room_message(&TeamRoomMessageRow {
                id: new_id(),
                team_id: team.id.clone(),
                author: "person".to_owned(),
                bot_id: None,
                text: "Revisá los archivos de duwest".to_owned(),
                task_id: None,
                routine_id: None,
                card: None,
                card_answer: None,
                reply_to: None,
                reply_bot_id: None,
                reply_session: None,
                reply_state: None,
                origin_team_id: None,
                source_team_name: None,
                channel: super::super::room::CHANNEL_CONFERENCE.to_owned(),
                truncated: false,
                session_id: None,
                created_at: now_ms(),
            })
            .expect("person message");
        let task = TaskRow {
            id: new_id(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "Revisar duwest".to_owned(),
            body: "Revisá el código".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("session-ok".to_owned()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_task(&task).expect("task");

        let finished = Session::Known(Box::new(AgentSession {
            id: "session-ok".to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "w1".to_owned(),
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Exited,
                exit: None,
            },
            activity: Some(Activity {
                state: ActivityState::Done,
                outcome: Some(Outcome::Success),
                source: ActivitySource::Hook,
                at_ms: 2,
                seen_at_ms: None,
            }),
            result: Some("Encontré 2 rutas principales en src/.".to_owned()),
            ..Default::default()
        }));

        let (did_latch, _) = super::latch_at_link_with(&store, None, &task, &finished).unwrap();
        assert!(did_latch);

        let messages = store.list_team_room(&team.id, None).unwrap();
        let last = messages.last().expect("bot outcome message");
        assert_eq!(last.channel, super::super::room::CHANNEL_CONFERENCE);
        assert!(!last.truncated);
        assert_eq!(last.session_id.as_deref(), Some("session-ok"));
        assert!(
            last.text.contains("Completada: Revisar duwest"),
            "{}",
            last.text
        );
        assert!(
            last.text.contains("Encontré 2 rutas principales en src/."),
            "{}",
            last.text
        );
    }

    #[test]
    fn long_room_outcome_is_concisely_summarized_with_session_reference() {
        let (store, task) = store_with_origin("session-long", TaskOrigin::Room);
        let long_result = format!(
            "First sentence summarizes the root cause cleanly. Second sentence notes the three files updated in core. {}",
            "Detailed log line about module behavior and edge cases. ".repeat(20)
        );
        assert!(long_result.chars().count() > 800);

        let finished = Session::Known(Box::new(AgentSession {
            id: "session-long".to_owned(),
            kind: "claude".to_owned(),
            workspace_id: "w1".to_owned(),
            created_at_ms: 1,
            execution: Execution {
                state: TerminalState::Exited,
                exit: None,
            },
            activity: Some(Activity {
                state: ActivityState::Done,
                outcome: Some(Outcome::Success),
                source: ActivitySource::Hook,
                at_ms: 2,
                seen_at_ms: None,
            }),
            result: Some(long_result),
            ..Default::default()
        }));

        let (did_latch, _) = super::latch_at_link_with(&store, None, &task, &finished).unwrap();
        assert!(did_latch);

        let messages = store.list_team_room(&task.team_id, None).unwrap();
        let posted = &messages[0];
        assert!(posted.truncated);
        assert_eq!(posted.session_id.as_deref(), Some("session-long"));
        assert_eq!(posted.task_id.as_deref(), Some(task.id.as_str()));
        assert!(
            posted.text.chars().count() < 550,
            "room post must stay concise instead of dumping 1200+ chars: {}",
            posted.text.chars().count()
        );
        assert!(
            posted
                .text
                .contains("First sentence summarizes the root cause cleanly."),
            "{}",
            posted.text
        );
        assert!(
            !posted.text.contains("session-long") && !posted.text.contains(&task.id),
            "task-linked room messages must avoid raw UUID noise when task/session links cover detail: {}",
            posted.text
        );
    }

    #[test]
    fn reassigned_task_completion_surfaces_initial_and_completing_bot_without_duplication() {
        use massorca_core_store::{BotRow, TeamMissionRow, TeamMissionTaskRow};

        let store = Store::open_in_memory().expect("in-memory store");
        let team = TeamRow {
            id: new_id(),
            name: "alpha".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).unwrap();
        let javier = BotRow {
            id: "bot-javier".to_owned(),
            team_id: team.id.clone(),
            name: "Javier".to_owned(),
            job: "Reviewer".to_owned(),
            kind: "codex".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };
        let estrellita = BotRow {
            id: "bot-estrellita".to_owned(),
            team_id: team.id.clone(),
            name: "Estrellita".to_owned(),
            job: "Reviewer".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 2,
        };
        store.insert_bot(&javier).unwrap();
        store.insert_bot(&estrellita).unwrap();

        let mission = TeamMissionRow {
            id: "m-1".to_owned(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Audit".to_owned(),
            goal: "Audit repo".to_owned(),
            status: "active".to_owned(),
            coordinator_session_id: None,
            monitor_state: "awake".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: 1,
            updated_at: 1,
            closed_at: None,
        };
        store.insert_team_mission(&mission).unwrap();

        let task1 = TaskRow {
            id: "task-1".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: Some(javier.id.clone()),
            title: "[Reviewer] Audit repo".to_owned(),
            body: "Audit repo".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("sess-j".to_owned()),
            outcome: Some(TaskOutcome::Failure),
            error: Some("codex failed".to_owned()),
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        let task2 = TaskRow {
            id: "task-2".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: Some(estrellita.id.clone()),
            title: "[Reviewer] Audit repo".to_owned(),
            body: "Audit repo".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("sess-e".to_owned()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 2,
            updated_at: 2,
        };
        store.insert_task(&task1).unwrap();
        store.insert_task(&task2).unwrap();

        store
            .insert_team_mission_task(&TeamMissionTaskRow {
                id: "mt-1".to_owned(),
                mission_id: mission.id.clone(),
                team_id: team.id.clone(),
                task_id: Some(task1.id.clone()),
                bot_id: Some(javier.id.clone()),
                worker_id: None,
                role: "Reviewer".to_owned(),
                brief: "Audit repo".to_owned(),
                read_only: true,
                queue_state: "failed".to_owned(),
                queue_position: 1,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();
        store
            .insert_team_mission_task(&TeamMissionTaskRow {
                id: "mt-2".to_owned(),
                mission_id: mission.id.clone(),
                team_id: team.id.clone(),
                task_id: Some(task2.id.clone()),
                bot_id: Some(estrellita.id),
                worker_id: None,
                role: "Reviewer".to_owned(),
                brief: "Audit repo".to_owned(),
                read_only: true,
                queue_state: "running".to_owned(),
                queue_position: 2,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: 2,
                updated_at: 2,
            })
            .unwrap();

        let finished = session(
            "sess-e",
            TerminalState::Exited,
            ActivityState::Done,
            Some(Outcome::Success),
        );
        let (did_latch, _) = super::latch_at_link_with(&store, None, &task2, &finished).unwrap();
        assert!(did_latch);

        let messages = store.list_team_room(&team.id, None).unwrap();
        assert_eq!(messages[0].channel, super::super::room::CHANNEL_SWARM_BOARD);
        assert!(
            messages[0].text.contains("Javier → Estrellita"),
            "expected reassignment attribution in room post: {}",
            messages[0].text
        );

        // Same-bot retry must never duplicate `Javier → Javier`.
        let task3 = TaskRow {
            id: "task-3".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: Some(javier.id.clone()),
            title: "[Writer] Docs".to_owned(),
            body: "Docs".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some("sess-j2".to_owned()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 3,
            updated_at: 3,
        };
        store.insert_task(&task3).unwrap();
        for (idx, (mt_id, tid, state)) in [
            ("mt-3a", None, "failed"),
            ("mt-3b", Some(task3.id.clone()), "running"),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .insert_team_mission_task(&TeamMissionTaskRow {
                    id: mt_id.to_owned(),
                    mission_id: mission.id.clone(),
                    team_id: team.id.clone(),
                    task_id: tid,
                    bot_id: Some(javier.id.clone()),
                    worker_id: None,
                    role: "Writer".to_owned(),
                    brief: "Docs".to_owned(),
                    read_only: false,
                    queue_state: state.to_owned(),
                    queue_position: 3 + idx as i64,
                    workspace_id: None,
                    branch: None,
                    bring_back_status: None,
                    bring_back_commit: None,
                    bring_back_conflicts: None,
                    created_at: 3 + idx as i64,
                    updated_at: 3 + idx as i64,
                })
                .unwrap();
        }
        let finished_same = session(
            "sess-j2",
            TerminalState::Exited,
            ActivityState::Done,
            Some(Outcome::Success),
        );
        super::latch_at_link_with(&store, None, &task3, &finished_same).unwrap();
        let messages = store.list_team_room(&team.id, None).unwrap();
        let same_msg = messages.last().unwrap();
        assert!(
            !same_msg.text.contains("Javier → Javier"),
            "{}",
            same_msg.text
        );
    }

    #[test]
    fn pending_approval_notifies_both_conference_and_swarm_board_once_per_request_id() {
        use massorca_core_store::{
            AgentSessionRow, NewChatItem, RunMode, SessionOrigin, TeamMissionRow,
            TeamMissionTaskRow, TeamSwarmWorkerRow,
        };
        use massorca_protocol::methods::chat::{Approval, ApprovalState, ChatItemBody, RunType};

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("store");
        let agents = super::super::task_start::run_scope_tests::agents_over(&store, dir.path());

        let team = TeamRow {
            id: new_id(),
            name: "alpha".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).unwrap();
        let mission = TeamMissionRow {
            id: new_id(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Fix build".to_owned(),
            goal: "Fix build".to_owned(),
            status: "active".to_owned(),
            coordinator_session_id: None,
            monitor_state: "awake".to_owned(),
            monitor_last_check_at: None,
            origin_team_id: None,
            origin_room_message_id: None,
            created_at: 1,
            updated_at: 1,
            closed_at: None,
        };
        store.insert_team_mission(&mission).unwrap();

        let proj_dir = dir.path().join("proj");
        std::fs::create_dir_all(&proj_dir).expect("proj dir");
        let proj = massorca_core_store::ProjectRow {
            id: "p-1".to_owned(),
            kind: massorca_core_store::ProjectKind::Folder,
            path: proj_dir.to_string_lossy().to_string(),
            path_key: proj_dir.to_string_lossy().to_string(),
            name: "proj".to_owned(),
            workspaces_root: dir.path().join("ws-root").to_string_lossy().to_string(),
            base_ref: None,
            icon: None,
            added_at: 1,
        };
        store.insert_project(&proj).unwrap();
        let ws = massorca_core_store::WorkspaceRow {
            id: "w-1".to_owned(),
            project_id: "p-1".to_owned(),
            kind: massorca_core_store::WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: proj.path.clone(),
            path_key: proj.path.clone(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: massorca_core_store::WorkspaceState::Ready,
            request_id: None,
            created_at: 1,
            comment: None,
            in_place: true,
            name_generated: false,
        };
        store.insert_workspace(&ws).unwrap();

        let session_id = new_id();
        store
            .insert_agent_session_with_origin(
                &AgentSessionRow {
                    id: session_id.clone(),
                    kind: "claude".to_owned(),
                    workspace_id: "w-1".to_owned(),
                    parent_id: None,
                    title: Some("Worker".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: 1,
                    exit: None,
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: RunMode::default(),
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                    unlisted: false,
                    side_question_of: None,
                },
                &SessionOrigin::default(),
                Some("run-w1"),
            )
            .unwrap();
        store.open_chat_journal(&session_id, "ep-1").unwrap();

        let task = TaskRow {
            id: new_id(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "[Implementer] Fix build".to_owned(),
            body: "Fix build".to_owned(),
            origin: TaskOrigin::Room,
            session_id: Some(session_id.clone()),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_task(&task).unwrap();
        let worker = TeamSwarmWorkerRow {
            id: new_id(),
            team_id: team.id.clone(),
            mission_id: mission.id.clone(),
            name: "implementer".to_owned(),
            role: "Implementer".to_owned(),
            brief: "Fix build".to_owned(),
            character: "square".to_owned(),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            read_only: false,
            status: "running".to_owned(),
            task_id: Some(task.id.clone()),
            session_id: Some(session_id.clone()),
            workspace_id: None,
            branch: None,
            bring_back_status: None,
            bring_back_commit: None,
            bring_back_conflicts: None,
            created_at: 1,
            updated_at: 1,
            closed_at: None,
        };
        store.insert_team_swarm_worker(&worker).unwrap();
        store
            .insert_team_mission_task(&TeamMissionTaskRow {
                id: new_id(),
                mission_id: mission.id,
                team_id: team.id.clone(),
                task_id: Some(task.id.clone()),
                bot_id: None,
                worker_id: Some(worker.id),
                role: "Implementer".to_owned(),
                brief: "Fix build".to_owned(),
                read_only: false,
                queue_state: "running".to_owned(),
                queue_position: 1,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: 1,
                updated_at: 1,
            })
            .unwrap();

        let approval_body = serde_json::to_string(&ChatItemBody::Approval(Approval {
            request_id: "req-bash-1".to_owned(),
            tool: "Bash".to_owned(),
            input_summary: "cargo test".to_owned(),
            truncated: false,
            tool_use_id: None,
            can_always: false,
            suggestions: Vec::new(),
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        }))
        .unwrap();
        store
            .add_chat_item(
                &session_id,
                &NewChatItem {
                    id: "item-appr-1",
                    turn: None,
                    parent: None,
                    at_ms: 2,
                    item_type: "approval",
                    body: &approval_body,
                    text: None,
                },
                10,
            )
            .unwrap();

        let waiting_session = session(
            &session_id,
            TerminalState::Live,
            ActivityState::Waiting,
            None,
        );
        let Session::Known(mut waiting_snapshot) = waiting_session else {
            panic!("expected known session");
        };
        waiting_snapshot.run = RunType::Chat;

        let first = super::maybe_tell_waiting_approval(&store, &agents, &waiting_snapshot)
            .expect("first notification");
        assert_eq!(first.as_deref(), Some(team.id.as_str()));

        let room = store.list_team_room(&team.id, None).unwrap();
        assert_eq!(room.len(), 2);
        assert!(
            room.iter()
                .any(|m| m.channel == super::super::room::CHANNEL_CONFERENCE)
        );
        assert!(
            room.iter()
                .any(|m| m.channel == super::super::room::CHANNEL_SWARM_BOARD)
        );
        for msg in &room {
            assert!(msg.text.contains("@implementer"), "{}", msg.text);
            assert!(msg.text.contains("Bash"), "{}", msg.text);
            assert!(msg.text.contains(&task.id), "{}", msg.text);
            assert!(msg.text.contains(&session_id), "{}", msg.text);
            assert!(!msg.truncated);
            assert_eq!(msg.session_id.as_deref(), Some(session_id.as_str()));
        }

        // Duplicate notification for the same request_id is suppressed.
        let repeat = super::maybe_tell_waiting_approval(&store, &agents, &waiting_snapshot)
            .expect("repeat check");
        assert_eq!(repeat, None);
        assert_eq!(store.list_team_room(&team.id, None).unwrap().len(), 2);

        // A new request_id notifies again.
        let approval_body_2 = serde_json::to_string(&ChatItemBody::Approval(Approval {
            request_id: "req-edit-2".to_owned(),
            tool: "Edit".to_owned(),
            input_summary: "src/lib.rs".to_owned(),
            truncated: false,
            tool_use_id: None,
            can_always: false,
            suggestions: Vec::new(),
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        }))
        .unwrap();
        store
            .add_chat_item(
                &session_id,
                &NewChatItem {
                    id: "item-appr-2",
                    turn: None,
                    parent: None,
                    at_ms: 3,
                    item_type: "approval",
                    body: &approval_body_2,
                    text: None,
                },
                11,
            )
            .unwrap();
        let second = super::maybe_tell_waiting_approval(&store, &agents, &waiting_snapshot)
            .expect("second notification");
        assert_eq!(second.as_deref(), Some(team.id.as_str()));
        assert_eq!(store.list_team_room(&team.id, None).unwrap().len(), 4);
    }
}
