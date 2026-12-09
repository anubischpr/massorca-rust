//! Natural Conference Room Swarm routing (decision 0250):
//! - `@SpecificUserBot` -> direct fast path without waking Monitor or spawning dynamic workers.
//! - No `@` (or `@Coordinator`) -> non-blocking Coordinator intent classification:
//!   - Conversation / quick query -> direct reply in room (no Board tasks, no dynamic workers, Monitor stays asleep).
//!   - Work request -> launches Swarm mission (Board tasks, user-bot priority, ephemeral workers, lane queue, wakes Monitor).

use std::sync::Arc;

use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_store::{
    BotRow, Store, TeamRoomMessageRow, TeamRoomSwarmRouteRow, TeamRow, TeamSystemRoleRow, now_ms,
};
use massorca_core_workspace::Workspaces;
use massorca_protocol::ErrorBody;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::tasks::Column;
use massorca_protocol::methods::teams::SwarmSenderKind;

use crate::context::AppState;
use crate::features::workspace_domain::for_mutation_in;

use super::room::{Start, insert_row, new_line};
use super::room_mention::Mentions;
use super::room_reply_end::{ReplyEnd, reply_end, stop_run};
use super::swarm::{ensure_defaults, insert_swarm_room_line};
use super::swarm_dispatch::{PlannedSubtask, launch_mission};
use super::task_start::{Changes, RoomRun, publish_changes, start_room_run};
use super::task_state::{self, Session};
use super::team_delegate::read_only_mode_of;
use super::{blocking_state, selectors, store_error};

const COORDINATOR_PROMPT_END: &str = "End of the user request.";
const SWARM_DECISION_PREFIX: &str = "SWARM_DECISION:";
const NO_SECRETS: &str = "Coordinator classification runs without vault variables";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    Conversation,
    Work,
}

#[derive(Debug, Clone)]
enum CoordinatorDecision {
    Conversation { reply: String },
    Work { subtasks: Vec<PlannedSubtask> },
}

/// True when `text` explicitly mentions `@Coordinator` (or `@Monitor`) at the start of a word.
pub(super) fn mentions_coordinator(text: &str) -> bool {
    mentions_role(text, "coordinator")
}

pub(super) fn mentions_monitor(text: &str) -> bool {
    mentions_role(text, "monitor")
}

fn mentions_role(text: &str, role: &str) -> bool {
    let lower = text.to_lowercase();
    let needle = format!("@{role}");
    lower.match_indices(&needle).any(|(at, _)| {
        let before = lower[..at].chars().next_back();
        let after = lower[at + needle.len()..].chars().next();
        before.is_none_or(|c| !c.is_alphanumeric()) && after.is_none_or(|c| !c.is_alphanumeric())
    })
}

pub(super) struct CoordinatorRequest<'a> {
    pub(super) mentions: &'a Mentions,
    pub(super) quoted: Option<&'a TeamRoomMessageRow>,
    pub(super) ask: Option<bool>,
    pub(super) text: String,
}

/// Routes a person's Conference Room line to Coordinator (non-blocking).
///
/// - Stores the person's message immediately.
/// - If `Coordinator` has a runnable agent kind in read-only mode and `start.at_once` is true, starts a
///   non-blocking Coordinator turn; `task_outcome` settles it when the turn completes.
/// - If `start.at_once` is false or the agent cannot start (e.g. `agent.not_installed`), classifies deterministically
///   right away so the room never hangs or refuses valid input.
pub(super) fn route_to_coordinator(
    store: &Store,
    agents: &Agents,
    start: Start,
    team: &TeamRow,
    bots: &[BotRow],
    request: CoordinatorRequest<'_>,
    changes: &mut Changes,
) -> Result<(Vec<TeamRoomMessageRow>, bool), ErrorBody> {
    let CoordinatorRequest {
        mentions,
        quoted,
        ask,
        text,
    } = request;
    let now = now_ms();
    ensure_defaults(store, &team.id, now)?;
    let coordinator = store
        .get_team_system_role(&team.id, "coordinator")
        .map_err(store_error)?
        .ok_or_else(|| ErrorBody::new(massorca_protocol::codes::INTERNAL, "coordinator missing"))?;

    let mut person_line = new_line(team, None, text.clone(), None);
    person_line.reply_to = quoted.map(|q| q.id.clone());
    insert_row(store, &person_line)?;

    let project_id = mentions.project.as_ref().map(|p| p.id.clone());
    let forced_conversation = ask == Some(true)
        || (ask.is_none() && quoted.is_some_and(is_coordinator_line))
        || mentions_monitor(&text);

    // If Monitor is explicitly mentioned for status/check or explicit conversational reply, respond directly.
    if mentions_monitor(&text) && !mentions_coordinator(&text) {
        let reply = synthesize_status_reply(store, agents, team, bots, &text)?;
        let monitor = store
            .get_team_system_role(&team.id, "monitor")
            .map_err(store_error)?;
        let (id, character) = monitor
            .map(|r| (Some(r.id), r.character))
            .unwrap_or((None, "diamond".to_owned()));
        let answer = insert_swarm_room_line(
            store,
            team,
            SwarmSenderKind::Monitor,
            id,
            "Monitor",
            &character,
            reply,
            None,
        )?;
        changes.room = Some(team.id.clone());
        return Ok((vec![person_line, answer], false));
    }

    if forced_conversation {
        let reply = synthesize_status_reply(store, agents, team, bots, &text)?;
        let answer = insert_swarm_room_line(
            store,
            team,
            SwarmSenderKind::Coordinator,
            Some(coordinator.id),
            "Coordinator",
            &coordinator.character,
            reply,
            None,
        )?;
        changes.room = Some(team.id.clone());
        return Ok((vec![person_line, answer], false));
    }

    // Attempt non-blocking Coordinator agent classification when live execution is enabled.
    if start.at_once
        && coordinator.enabled
        && let Some(mode) = read_only_mode_of(agents, &coordinator.kind)
    {
        let route_row = TeamRoomSwarmRouteRow {
            message_id: person_line.id.clone(),
            team_id: team.id.clone(),
            session_id: None,
            project_id: project_id.clone(),
            start: start.at_once,
            admin: start.admin(),
            state: "open".to_owned(),
            created_at: now,
        };
        if store.insert_team_room_swarm_route(&route_row).is_ok() {
            let prompt = coordinator_prompt(team, bots, &text);
            let run = RoomRun {
                kind: coordinator.kind.clone(),
                prompt,
                title: "Coordinator classifying Conference room request".to_owned(),
                request: format!("team.swarm_route:{}", person_line.id),
                read_only: true,
                permission_mode: Some(mode),
            };
            match start_room_run(
                store,
                agents,
                &start.workspaces,
                team,
                run,
                SecretGrant::Withhold(NO_SECRETS),
                changes,
            ) {
                Ok(session) => {
                    store
                        .set_team_room_swarm_route_session(&person_line.id, &session)
                        .map_err(store_error)?;
                    if let Ok(Session::Known(shown)) = task_state::load_id(agents, &session)
                        && let Some(end) = reply_end(&shown)
                        && let Some(claimed) = store
                            .claim_team_room_swarm_route(&person_line.id)
                            .map_err(store_error)?
                    {
                        stop_run(agents, Some(&session));
                        let (extra, wake) = apply_coordinator_decision(
                            store,
                            agents,
                            &start.workspaces,
                            team,
                            &coordinator,
                            bots,
                            &claimed,
                            &person_line,
                            answer_of(&end),
                            changes,
                        )?;
                        let mut lines = vec![person_line];
                        lines.extend(extra);
                        return Ok((lines, wake));
                    }
                    // Non-blocking: return person's line immediately while Coordinator classifies in background.
                    changes.room = Some(team.id.clone());
                    return Ok((vec![person_line], false));
                }
                Err(_) => {
                    // Agent binary unavailable or refused start: claim and resolve deterministically below.
                    let _ = store.claim_team_room_swarm_route(&person_line.id);
                }
            }
        }
    }

    let (extra, wake) = resolve_locally(
        store,
        agents,
        &start.workspaces,
        team,
        &coordinator,
        bots,
        project_id.as_deref(),
        &person_line,
        start.at_once,
        start.grant,
        ask,
        changes,
    )?;
    let mut lines = vec![person_line];
    lines.extend(extra);
    Ok((lines, wake))
}

/// Settles an open non-blocking Coordinator classification run once its session ends.
pub(crate) async fn settle(state: &Arc<AppState>, session: String, end: ReplyEnd) {
    let probe = session.clone();
    let route = blocking_state(state, move |store, _agents| {
        Ok(store
            .find_team_room_swarm_route_by_session(&probe)
            .map_err(store_error)?
            .filter(|r| r.state == "open"))
    })
    .await;
    let Ok(Some(route)) = route else {
        return;
    };
    let route_team_id = route.team_id.clone();
    let workspaces = match for_mutation_in(state).await {
        Ok(w) => w,
        Err(error) => {
            tracing::warn!(code = %error.code, "swarm route settle waiting: {}", error.message);
            let _ = blocking_state(state, move |store, agents| {
                let Some(claimed) = store
                    .claim_team_room_swarm_route(&route.message_id)
                    .map_err(store_error)?
                else {
                    return Ok(());
                };
                stop_run(agents, Some(&session));
                let team = selectors::team(store, &claimed.team_id)?;
                ensure_defaults(store, &team.id, now_ms())?;
                if let Some(coordinator) = store
                    .get_team_system_role(&team.id, "coordinator")
                    .map_err(store_error)?
                {
                    let _ = insert_swarm_room_line(
                        store,
                        &team,
                        SwarmSenderKind::Coordinator,
                        Some(coordinator.id),
                        "Coordinator",
                        &coordinator.character,
                        format!(
                            "Coordinator could not settle this request: {}",
                            error.message
                        ),
                        None,
                    );
                }
                Ok(())
            })
            .await;
            state.events.publish(ChangeEvent {
                topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
                id: route_team_id,
            });
            return;
        }
    };
    let answer = answer_of(&end).map(str::to_owned);
    let settled = blocking_state(state, move |store, agents| {
        let Some(claimed) = store
            .claim_team_room_swarm_route(&route.message_id)
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        stop_run(agents, Some(&session));
        let team = selectors::team(store, &claimed.team_id)?;
        ensure_defaults(store, &team.id, now_ms())?;
        let coordinator = store
            .get_team_system_role(&team.id, "coordinator")
            .map_err(store_error)?
            .ok_or_else(|| {
                ErrorBody::new(massorca_protocol::codes::INTERNAL, "coordinator missing")
            })?;
        let bots = store.list_bots(&team.id).map_err(store_error)?;
        let Some(person_line) = store
            .get_team_room_message(&claimed.message_id)
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        let mut changes = Changes::default();
        let (_lines, wake) = apply_coordinator_decision(
            store,
            agents,
            &workspaces,
            &team,
            &coordinator,
            &bots,
            &claimed,
            &person_line,
            answer.as_deref(),
            &mut changes,
        )?;
        Ok(Some((team.id, changes, wake)))
    })
    .await;

    match settled {
        Ok(Some((team_id, changes, wake))) => {
            publish_changes(state, &changes);
            if changes.room.as_deref() != Some(team_id.as_str()) {
                state.events.publish(ChangeEvent {
                    topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
                    id: team_id.clone(),
                });
            }
            state.events.publish(ChangeEvent {
                topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
                id: team_id,
            });
            if wake {
                state.swarm_wakeup.notify_one();
            }
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(code = %error.code, "swarm route settle failed: {}", error.message);
            state.events.publish(ChangeEvent {
                topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
                id: route_team_id,
            });
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "applies coordinator routing decision across store, agents, workspaces, and room state"
)]
fn apply_coordinator_decision(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    coordinator: &TeamSystemRoleRow,
    bots: &[BotRow],
    route: &TeamRoomSwarmRouteRow,
    person_line: &TeamRoomMessageRow,
    answer: Option<&str>,
    changes: &mut Changes,
) -> Result<(Vec<TeamRoomMessageRow>, bool), ErrorBody> {
    let grant = if route.admin {
        SecretGrant::Provide
    } else {
        SecretGrant::Withhold("non-admin room post")
    };
    let decision = answer
        .and_then(|raw| parse_coordinator_output(raw, &person_line.text))
        .unwrap_or_else(|| {
            deterministic_decision(store, agents, team, bots, &person_line.text, None)
        });

    match decision {
        CoordinatorDecision::Conversation { reply } => {
            let msg = insert_swarm_room_line(
                store,
                team,
                SwarmSenderKind::Coordinator,
                Some(coordinator.id.clone()),
                "Coordinator",
                &coordinator.character,
                reply,
                None,
            )?;
            changes.room = Some(team.id.clone());
            Ok((vec![msg], false))
        }
        CoordinatorDecision::Work { subtasks } => {
            let launched = launch_mission(
                store,
                agents,
                workspaces,
                team,
                Some(person_line.id.clone()),
                route.project_id.as_deref(),
                &person_line.text,
                subtasks,
                route.start,
                grant,
                changes,
            )?;
            Ok((launched.room_messages, launched.wake_monitor))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes local deterministic routing fallback across store, agents, workspaces, and room state"
)]
fn resolve_locally(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    coordinator: &TeamSystemRoleRow,
    bots: &[BotRow],
    project_id: Option<&str>,
    person_line: &TeamRoomMessageRow,
    at_once: bool,
    grant: SecretGrant,
    ask: Option<bool>,
    changes: &mut Changes,
) -> Result<(Vec<TeamRoomMessageRow>, bool), ErrorBody> {
    match deterministic_decision(store, agents, team, bots, &person_line.text, ask) {
        CoordinatorDecision::Conversation { reply } => {
            let msg = insert_swarm_room_line(
                store,
                team,
                SwarmSenderKind::Coordinator,
                Some(coordinator.id.clone()),
                "Coordinator",
                &coordinator.character,
                reply,
                None,
            )?;
            changes.room = Some(team.id.clone());
            Ok((vec![msg], false))
        }
        CoordinatorDecision::Work { subtasks } => {
            let launched = launch_mission(
                store,
                agents,
                workspaces,
                team,
                Some(person_line.id.clone()),
                project_id,
                &person_line.text,
                subtasks,
                at_once,
                grant,
                changes,
            )?;
            Ok((launched.room_messages, launched.wake_monitor))
        }
    }
}

/// Classifies a Conference Room message into `Conversation` vs `Work`.
pub(super) fn classify_intent(text: &str, ask: Option<bool>) -> Intent {
    if ask == Some(true) {
        return Intent::Conversation;
    }
    if ask == Some(false) {
        return Intent::Work;
    }
    let cleaned = strip_role_mentions(text);
    let lower = cleaned.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Intent::Conversation;
    }

    let greetings = [
        "hi",
        "hello",
        "hey",
        "hola",
        "thanks",
        "thank you",
        "thx",
        "ping",
        "yo",
        "sup",
        "good morning",
        "good afternoon",
        "good evening",
        "buenas",
        "buenos dias",
    ];
    let bare = lower.trim_end_matches(['!', '.', '?', ',']).trim();
    if greetings.contains(&bare) {
        return Intent::Conversation;
    }

    let work_verbs = [
        "implement",
        "build",
        "create",
        "add",
        "fix",
        "refactor",
        "write",
        "update",
        "edit",
        "modify",
        "deploy",
        "migrate",
        "delete",
        "remove",
        "test",
        "analyze",
        "review",
        "audit",
        "inspect",
        "investigate",
        "run",
        "parse",
        "generate",
        "design",
        "wire",
        "setup",
        "configure",
    ];

    let first_word = lower
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    let starts_with_greeting =
        greetings.contains(&first_word) && lower.split_whitespace().count() <= 8;

    let contains_work_verb = lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| work_verbs.contains(&w));

    if starts_with_greeting && !contains_work_verb {
        return Intent::Conversation;
    }

    let status_phrases = [
        "status",
        "how is",
        "how are",
        "what is the",
        "what's the",
        "whats the",
        "who is",
        "who's",
        "progress",
        "any update",
        "what happened",
        "how many",
    ];
    if status_phrases.iter().any(|p| lower.contains(p)) && !contains_work_verb {
        return Intent::Conversation;
    }

    if lower.ends_with('?') && !contains_work_verb {
        return Intent::Conversation;
    }

    Intent::Work
}

/// Decomposes a work request into one or more structured subtasks, inferring `read_only` for inspection/review work.
pub(super) fn decompose_work_request(text: &str) -> Vec<PlannedSubtask> {
    let cleaned = strip_role_mentions(text);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return vec![PlannedSubtask {
            role: "Implementer".to_owned(),
            brief: text.trim().to_owned(),
            read_only: false,
        }];
    }

    let mut parts: Vec<String> = Vec::new();
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > 1 && lines.iter().filter(|l| starts_with_list_marker(l)).count() >= 2 {
        for line in lines {
            if let Some(stripped) = strip_list_marker(line) {
                parts.push(stripped);
            } else if let Some(last) = parts.last_mut() {
                last.push(' ');
                last.push_str(line);
            } else {
                parts.push(line.to_owned());
            }
        }
    } else if trimmed.contains(';') {
        parts = trimmed
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
    } else {
        parts = split_clauses_on_and(trimmed);
    }

    if parts.is_empty() {
        parts.push(trimmed.to_owned());
    }

    parts
        .into_iter()
        .map(|brief| {
            let read_only = is_read_only_subtask(&brief);
            let role = infer_subtask_role(&brief, read_only);
            PlannedSubtask {
                role,
                brief,
                read_only,
            }
        })
        .collect()
}

fn deterministic_decision(
    store: &Store,
    agents: &Agents,
    team: &TeamRow,
    bots: &[BotRow],
    text: &str,
    ask: Option<bool>,
) -> CoordinatorDecision {
    match classify_intent(text, ask) {
        Intent::Conversation => CoordinatorDecision::Conversation {
            reply: synthesize_status_reply(store, agents, team, bots, text)
                .unwrap_or_else(|_| "Ready in the Conference Room. Ask a question or describe work to start a mission.".to_owned()),
        },
        Intent::Work => CoordinatorDecision::Work {
            subtasks: decompose_work_request(text),
        },
    }
}

fn synthesize_status_reply(
    store: &Store,
    agents: &Agents,
    team: &TeamRow,
    bots: &[BotRow],
    text: &str,
) -> Result<String, ErrorBody> {
    let lower = strip_role_mentions(text).to_ascii_lowercase();
    let tasks = store.list_tasks(Some(&team.id)).map_err(store_error)?;
    let missions = store
        .list_team_missions(&team.id, false)
        .map_err(store_error)?;
    let workers = store
        .list_team_swarm_workers(&team.id, None, false)
        .map_err(store_error)?;

    let mut open = 0usize;
    let mut running = 0usize;
    let mut waiting = 0usize;
    let mut done = 0usize;
    for task in &tasks {
        let standing = task_state::standing(task, &task_state::load(agents, task)?);
        match standing.column {
            Column::Open => open += 1,
            Column::Running => running += 1,
            Column::Waiting => waiting += 1,
            Column::Done => done += 1,
            Column::Unknown => {}
        }
    }

    if lower.contains("status")
        || lower.contains("progress")
        || lower.contains("task")
        || lower.contains("mission")
        || lower.contains("bot")
        || lower.contains("who")
    {
        let bot_summary = if bots.is_empty() {
            "0 user bots configured".to_owned()
        } else {
            let names: Vec<&str> = bots.iter().map(|b| b.name.as_str()).collect();
            format!("{} user bot(s) ({})", bots.len(), names.join(", "))
        };
        return Ok(format!(
            "Team {} status: {} active mission(s), {} active ephemeral worker(s), {}. Board: {} open, {} running, {} waiting, {} done.",
            team.name,
            missions.len(),
            workers.len(),
            bot_summary,
            open,
            running,
            waiting,
            done
        ));
    }

    Ok(format!(
        "Coordinator here for team {}. {} active mission(s), {} user bot(s). Tell me what to build or ask about status anytime.",
        team.name,
        missions.len(),
        bots.len()
    ))
}

fn coordinator_prompt(team: &TeamRow, bots: &[BotRow], text: &str) -> String {
    let mut prompt = format!(
        "You are the Coordinator for team {}. Classify the user's message and respond ONLY with a single line starting with `{SWARM_DECISION_PREFIX}` followed by JSON.\n\
         For greetings, status questions, or quick lookups (no work to execute): {SWARM_DECISION_PREFIX}{{\"intent\":\"conversation\",\"reply\":\"<concise answer>\"}}\n\
         For actionable work requests: {SWARM_DECISION_PREFIX}{{\"intent\":\"work\",\"subtasks\":[{{\"role\":\"<role>\",\"brief\":\"<subtask>\",\"read_only\":false}}]}}\n",
        team.name
    );
    if !bots.is_empty() {
        prompt.push_str("\nAvailable user bots:\n");
        for bot in bots {
            prompt.push_str(&format!("- {}: {}\n", bot.name, bot.job));
        }
    }
    prompt.push_str(&format!(
        "\nUser request:\n{text}\n{COORDINATOR_PROMPT_END}\n"
    ));
    prompt
}

fn parse_coordinator_output(raw: &str, original_text: &str) -> Option<CoordinatorDecision> {
    let tail = raw
        .rsplit_once(COORDINATOR_PROMPT_END)
        .map_or(raw, |(_, after)| after);
    for line in tail.lines().rev() {
        let trimmed = line.trim();
        let Some(json_part) = trimmed.strip_prefix(SWARM_DECISION_PREFIX) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(json_part.trim()) else {
            continue;
        };
        match value.get("intent").and_then(|v| v.as_str()) {
            Some("conversation") => {
                let reply = value
                    .get("reply")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_owned();
                return Some(CoordinatorDecision::Conversation { reply });
            }
            Some("work") => {
                let mut subtasks = Vec::new();
                if let Some(items) = value.get("subtasks").and_then(|v| v.as_array()) {
                    for item in items {
                        let brief = item
                            .get("brief")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        if let Some(brief) = brief {
                            let role = item
                                .get("role")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or("Implementer")
                                .to_owned();
                            let read_only = item
                                .get("read_only")
                                .and_then(|v| v.as_bool())
                                .unwrap_or_else(|| is_read_only_subtask(brief));
                            subtasks.push(PlannedSubtask {
                                role,
                                brief: brief.to_owned(),
                                read_only,
                            });
                        }
                    }
                }
                if subtasks.is_empty() {
                    subtasks = decompose_work_request(original_text);
                }
                return Some(CoordinatorDecision::Work { subtasks });
            }
            _ => {}
        }
    }
    None
}

fn is_coordinator_line(line: &TeamRoomMessageRow) -> bool {
    line.author == "bot" && line.bot_id.is_none()
}

fn answer_of(end: &ReplyEnd) -> Option<&str> {
    match end {
        ReplyEnd::Finished(Some(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn strip_role_mentions(text: &str) -> String {
    let mut kept_lines = Vec::new();
    for line in text.lines() {
        let mut out = String::new();
        for word in line.split_whitespace() {
            let lower = word
                .trim_matches(|c: char| !c.is_alphanumeric() && c != '@')
                .to_ascii_lowercase();
            if lower == "@coordinator" || lower == "@monitor" {
                continue;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
        if !out.is_empty() {
            kept_lines.push(out);
        }
    }
    kept_lines.join("\n")
}

fn starts_with_list_marker(line: &str) -> bool {
    strip_list_marker(line).is_some()
}

fn strip_list_marker(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
    {
        let s = rest.trim();
        return (!s.is_empty()).then(|| s.to_owned());
    }
    let digits_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_end > 0
        && let Some(after_num) = trimmed.get(digits_end..)
        && let Some(rest) = after_num
            .strip_prefix('.')
            .or_else(|| after_num.strip_prefix(')'))
    {
        let s = rest.trim();
        return (!s.is_empty()).then(|| s.to_owned());
    }
    None
}

fn split_clauses_on_and(text: &str) -> Vec<String> {
    let verbs = [
        "implement",
        "build",
        "create",
        "add",
        "fix",
        "refactor",
        "write",
        "update",
        "review",
        "audit",
        "inspect",
        "check",
        "test",
        "verify",
        "design",
        "wire",
        "document",
    ];
    let raw_parts: Vec<&str> = text
        .split(" and ")
        .flat_map(|chunk| chunk.split(", then "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if raw_parts.len() <= 1 {
        return vec![text.to_owned()];
    }
    let independent = raw_parts.iter().all(|part| {
        let first = part
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        verbs.contains(&first.as_str())
    });
    if independent {
        raw_parts.into_iter().map(str::to_owned).collect()
    } else {
        vec![text.to_owned()]
    }
}

fn is_read_only_subtask(brief: &str) -> bool {
    let lower = brief.to_ascii_lowercase();
    let first = lower
        .split(|c: char| !c.is_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    let read_verbs = [
        "review",
        "audit",
        "inspect",
        "analyze",
        "investigate",
        "read",
        "check",
    ];
    let write_verbs = [
        "implement",
        "build",
        "create",
        "add",
        "fix",
        "refactor",
        "write",
        "edit",
        "modify",
        "update",
        "delete",
        "remove",
        "migrate",
    ];
    read_verbs.contains(&first) && !write_verbs.iter().any(|v| lower.contains(v))
}

fn infer_subtask_role(brief: &str, read_only: bool) -> String {
    let lower = brief.to_ascii_lowercase();
    if read_only {
        if lower.contains("review") || lower.contains("audit") {
            return "Reviewer".to_owned();
        }
        return "Investigator".to_owned();
    }
    if lower.contains("test") || lower.contains("spec") {
        "Tester".to_owned()
    } else if lower.contains("doc") || lower.contains("readme") {
        "Writer".to_owned()
    } else if lower.contains("ui") || lower.contains("frontend") || lower.contains("css") {
        "Frontend".to_owned()
    } else {
        "Implementer".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intent_classification_distinguishes_conversation_and_work() {
        assert_eq!(classify_intent("hello", None), Intent::Conversation);
        assert_eq!(
            classify_intent("Hi Coordinator, what is the status?", None),
            Intent::Conversation
        );
        assert_eq!(
            classify_intent("How many tasks are running?", None),
            Intent::Conversation
        );
        assert_eq!(
            classify_intent("Implement OAuth login and write unit tests", None),
            Intent::Work
        );
        assert_eq!(classify_intent("Fix the parser bug", None), Intent::Work);
    }

    #[test]
    fn work_decomposition_splits_independent_subtasks_and_marks_readonly() {
        let tasks = decompose_work_request(
            "1. Review existing auth flow\n2. Implement JWT refresh endpoint\n3. Write integration tests",
        );
        assert_eq!(tasks.len(), 3);
        assert!(tasks[0].read_only);
        assert_eq!(tasks[0].role, "Reviewer");
        assert!(!tasks[1].read_only);
        assert!(!tasks[2].read_only);
        assert_eq!(tasks[2].role, "Tester");
    }

    #[test]
    fn coordinator_parser_ignores_prompt_instructions_before_delimiter() {
        let prompt = "instructions SWARM_DECISION:{\"intent\":\"work\"}\nUser request:\nhello\nEnd of the user request.\n";
        assert!(parse_coordinator_output(prompt, "hello").is_none());

        let with_reply = format!(
            "{prompt}SWARM_DECISION:{{\"intent\":\"conversation\",\"reply\":\"Hi there!\"}}"
        );
        match parse_coordinator_output(&with_reply, "hello") {
            Some(CoordinatorDecision::Conversation { reply }) => assert_eq!(reply, "Hi there!"),
            other => panic!("unexpected: {other:?}"),
        }
    }
}
