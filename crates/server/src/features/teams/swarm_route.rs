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
use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody, RunType};
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED,
};
use massorca_protocol::methods::tasks::Column;
use massorca_protocol::methods::teams::SwarmSenderKind;
use massorca_protocol::methods::usage::AccountUsage;

use crate::context::AppState;
use crate::features::workspace_domain::for_mutation_in;

use super::room::{Start, insert_row, new_line};
use super::room_mention::Mentions;
use super::room_quote::{QUOTE_CHARS, cut, excerpt, speaker_with_senders};
use super::room_reply_end::{MAX_REPLY_CHARS, ReplyEnd, reply_end, stop_run};
use super::swarm::{ensure_defaults, insert_swarm_room_line, sender_names_for_room};
use super::swarm_dispatch::{PlannedSubtask, launch_mission, launch_mission_with_usage};
use super::task_start::{Changes, RoomRun, publish_changes, start_room_run};
use super::task_state::{self, Session};
use super::team_delegate::read_only_mode_of;
use super::{blocking_state, selectors, store_error};

const COORDINATOR_PROMPT_END: &str = "End of the user request.";
const SWARM_DECISION_PREFIX: &str = "SWARM_DECISION:";
const NO_SECRETS: &str = "Coordinator classification runs without vault variables";
const CONVERSATION_HISTORY_LINES: usize = 12;

/// Detected language for Conference Room Coordinator, Monitor, and Swarm fallback messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoomLanguage {
    English,
    Spanish,
}

impl RoomLanguage {
    /// Detects whether `text` is Spanish or English, ignoring `@mentions`.
    pub(super) fn from_text(text: &str) -> Self {
        let stripped = strip_all_mentions(text);
        if stripped.chars().any(|c| {
            matches!(
                c,
                'á' | 'é'
                    | 'í'
                    | 'ó'
                    | 'ú'
                    | 'ü'
                    | 'ñ'
                    | 'Á'
                    | 'É'
                    | 'Í'
                    | 'Ó'
                    | 'Ú'
                    | 'Ü'
                    | 'Ñ'
                    | '¿'
                    | '¡'
            )
        }) {
            return Self::Spanish;
        }
        let lower = stripped.to_lowercase();
        let tokens: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        let es_hits = tokens.iter().filter(|w| SPANISH_WORDS.contains(w)).count();
        let en_hits = tokens.iter().filter(|w| ENGLISH_WORDS.contains(w)).count();
        if es_hits > 0 && es_hits >= en_hits {
            Self::Spanish
        } else {
            Self::English
        }
    }

    /// Resolves the active user language from `preferred_msg_id` or the newest person line in the room.
    pub(super) fn from_team_room(
        store: &Store,
        team_id: &str,
        preferred_msg_id: Option<&str>,
    ) -> Self {
        if let Some(msg_id) = preferred_msg_id
            && let Ok(Some(msg)) = store.get_team_room_message(msg_id)
        {
            return Self::from_text(&msg.text);
        }
        if let Ok(lines) = store.list_team_room(team_id, Some(30))
            && let Some(person_line) = lines.iter().rev().find(|l| l.author == "person")
        {
            return Self::from_text(&person_line.text);
        }
        Self::English
    }
}

const SPANISH_WORDS: &[&str] = &[
    "hola",
    "buenas",
    "buenos",
    "gracias",
    "como",
    "que",
    "quien",
    "donde",
    "cual",
    "cuando",
    "cuanto",
    "cuantos",
    "cuantas",
    "esta",
    "estan",
    "estoy",
    "estamos",
    "tienes",
    "tengo",
    "puedes",
    "puede",
    "podemos",
    "haz",
    "revisa",
    "revisar",
    "analiza",
    "analizar",
    "investiga",
    "investigar",
    "implementa",
    "implementar",
    "construye",
    "construir",
    "crea",
    "crear",
    "agrega",
    "agregar",
    "corrige",
    "corregir",
    "arregla",
    "arreglar",
    "muestra",
    "explica",
    "estado",
    "tarea",
    "tareas",
    "mision",
    "misiones",
    "equipo",
    "proyecto",
    "proyectos",
    "archivo",
    "archivos",
    "dime",
    "necesito",
    "quiero",
    "hay",
    "del",
    "las",
    "los",
    "una",
    "uno",
    "unos",
    "unas",
    "por",
    "para",
    "con",
    "sin",
    "sobre",
    "ayuda",
    "busca",
    "encuentra",
    "lee",
    "leer",
    "verifica",
    "verificar",
    "comprueba",
    "comprobar",
    "explora",
    "explorar",
    "trabajadores",
    "agentes",
    "tablero",
    "sala",
    "favor",
    "saludos",
    "dias",
    "tardes",
    "noches",
    "tal",
    "pasa",
    "paso",
    "pasando",
    "detuvo",
    "esperando",
    "listo",
    "ahora",
    "aqui",
    "esto",
    "eso",
    "todo",
    "nada",
    "algo",
];

const ENGLISH_WORDS: &[&str] = &[
    "hello",
    "hi",
    "hey",
    "thanks",
    "what",
    "how",
    "who",
    "where",
    "when",
    "why",
    "which",
    "the",
    "is",
    "are",
    "was",
    "were",
    "have",
    "has",
    "please",
    "can",
    "could",
    "would",
    "should",
    "status",
    "review",
    "analyze",
    "implement",
    "fix",
    "check",
    "create",
    "update",
    "build",
    "write",
    "task",
    "tasks",
    "project",
    "projects",
    "team",
    "with",
    "from",
    "this",
    "that",
    "about",
    "help",
    "inspect",
    "investigate",
    "audit",
    "show",
    "explain",
    "running",
    "waiting",
    "stopped",
    "stuck",
    "done",
    "subtask",
    "subtasks",
    "mission",
    "missions",
    "worker",
    "workers",
    "board",
    "room",
];

fn strip_all_mentions(text: &str) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        let trimmed = word.trim_start_matches(['(', '[', '"', '\'']);
        if trimmed.starts_with('@') {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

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
#[expect(
    clippy::too_many_arguments,
    reason = "routes room message to Coordinator with live usage snapshots for worker selection"
)]
pub(super) fn route_to_coordinator(
    store: &Store,
    agents: &Agents,
    start: Start,
    team: &TeamRow,
    bots: &[BotRow],
    request: CoordinatorRequest<'_>,
    usage_snapshots: &[AccountUsage],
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
    let forced_conversation =
        ask == Some(true) || (ask.is_none() && quoted.is_some_and(is_coordinator_line));

    // If Monitor is explicitly mentioned without Coordinator, answer directly with live status in the user's language.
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

    // Attempt non-blocking Coordinator model turn when live execution is enabled (for both conversation and work).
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
            let prompt = coordinator_prompt(
                store,
                agents,
                team,
                bots,
                quoted,
                &text,
                forced_conversation,
            );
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
                        let resolved_answer = resolve_coordinator_answer(
                            agents,
                            &session,
                            answer_of(&end).map(str::to_owned),
                        );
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
                            resolved_answer.as_deref(),
                            forced_conversation,
                            usage_snapshots,
                            changes,
                        )?;
                        let mut lines = vec![person_line];
                        lines.extend(extra);
                        return Ok((lines, wake));
                    }
                    // Non-blocking: return person's line immediately while Coordinator responds in background.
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
        usage_snapshots,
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
                    let lang =
                        RoomLanguage::from_team_room(store, &team.id, Some(&claimed.message_id));
                    let notice_text = match lang {
                        RoomLanguage::Spanish => format!(
                            "Coordinator no pudo resolver esta solicitud: {}",
                            error.message
                        ),
                        RoomLanguage::English => format!(
                            "Coordinator could not settle this request: {}",
                            error.message
                        ),
                    };
                    let _ = insert_swarm_room_line(
                        store,
                        &team,
                        SwarmSenderKind::Coordinator,
                        Some(coordinator.id),
                        "Coordinator",
                        &coordinator.character,
                        notice_text,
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
    let now = now_ms();
    let usage = state.usage.cached_snapshots(now);
    let settled = blocking_state(state, move |store, agents| {
        let Some(claimed) = store
            .claim_team_room_swarm_route(&route.message_id)
            .map_err(store_error)?
        else {
            return Ok(None);
        };
        let resolved_answer = resolve_coordinator_answer(agents, &session, answer);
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
        let forced_conversation = person_line
            .reply_to
            .as_deref()
            .and_then(|id| store.get_team_room_message(id).ok().flatten())
            .is_some_and(|q| is_coordinator_line(&q));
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
            resolved_answer.as_deref(),
            forced_conversation,
            &usage,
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
    reason = "applies coordinator routing decision across store, agents, workspaces, usage telemetry, and room state"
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
    forced_conversation: bool,
    usage_snapshots: &[AccountUsage],
    changes: &mut Changes,
) -> Result<(Vec<TeamRoomMessageRow>, bool), ErrorBody> {
    let grant = if route.admin {
        SecretGrant::Provide
    } else {
        SecretGrant::Withhold("non-admin room post")
    };
    let parsed = answer.and_then(|raw| parse_coordinator_output(raw, &person_line.text));
    let decision = match (parsed, forced_conversation) {
        (Some(CoordinatorDecision::Work { .. }), true) => {
            deterministic_decision(store, agents, team, bots, &person_line.text, Some(true))
        }
        (Some(decision), _) => decision,
        (None, _) => {
            let ask = forced_conversation.then_some(true);
            deterministic_decision(store, agents, team, bots, &person_line.text, ask)
        }
    };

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
        CoordinatorDecision::Work { mut subtasks } => {
            attach_reply_reference_to_subtasks(store, team, bots, person_line, &mut subtasks);
            let launched = launch_mission_with_usage(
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
                usage_snapshots,
                now_ms(),
                changes,
            )?;
            Ok((launched.room_messages, launched.wake_monitor))
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "executes local deterministic routing fallback across store, agents, workspaces, usage telemetry, and room state"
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
    usage_snapshots: &[AccountUsage],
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
        CoordinatorDecision::Work { mut subtasks } => {
            attach_reply_reference_to_subtasks(store, team, bots, person_line, &mut subtasks);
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
                usage_snapshots,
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
        "buenos días",
        "buenas tardes",
        "buenas noches",
        "que tal",
        "qué tal",
        "gracias",
        "muchas gracias",
        "saludos",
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
        // Spanish work verbs
        "implementa",
        "implementar",
        "construye",
        "construir",
        "crea",
        "crear",
        "agrega",
        "agregar",
        "añade",
        "añadir",
        "corrige",
        "corregir",
        "arregla",
        "arreglar",
        "refactoriza",
        "refactorizar",
        "escribe",
        "escribir",
        "actualiza",
        "actualizar",
        "edita",
        "editar",
        "modifica",
        "modificar",
        "despliega",
        "desplegar",
        "migra",
        "migrar",
        "elimina",
        "eliminar",
        "prueba",
        "probar",
        "analiza",
        "analizar",
        "revisa",
        "revisar",
        "audita",
        "auditar",
        "inspecciona",
        "inspeccionar",
        "investiga",
        "investigar",
        "ejecuta",
        "ejecutar",
        "diseña",
        "diseñar",
        "configura",
        "configurar",
        "lee",
        "leer",
        "verifica",
        "verificar",
        "comprueba",
        "comprobar",
        "explora",
        "explorar",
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
        "estado",
        "como va",
        "cómo va",
        "como esta",
        "cómo está",
        "cual es",
        "cuál es",
        "que paso",
        "qué pasó",
        "cuantas",
        "cuántas",
        "cuantos",
        "cuántos",
        "progreso",
        "novedades",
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
        Intent::Conversation => {
            let lang = RoomLanguage::from_text(text);
            let fallback = match lang {
                RoomLanguage::Spanish => {
                    "Listo en la Sala de Conferencias. Haz una pregunta o describe una tarea para iniciar una misión."
                }
                RoomLanguage::English => {
                    "Ready in the Conference Room. Ask a question or describe work to start a mission."
                }
            };
            CoordinatorDecision::Conversation {
                reply: synthesize_status_reply(store, agents, team, bots, text)
                    .unwrap_or_else(|_| fallback.to_owned()),
            }
        }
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
    let lang = RoomLanguage::from_text(text);
    let lower = strip_role_mentions(text).to_lowercase();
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

    let asks_status = [
        "status", "progress", "task", "mission", "bot", "who", "estado", "progreso", "tarea",
        "mision", "misión", "quien", "quién", "como va", "cómo va",
    ]
    .iter()
    .any(|kw| lower.contains(kw));

    if asks_status {
        return Ok(match lang {
            RoomLanguage::Spanish => {
                let bot_summary = if bots.is_empty() {
                    "0 bots de usuario configurados".to_owned()
                } else {
                    let names: Vec<&str> = bots.iter().map(|b| b.name.as_str()).collect();
                    format!("{} bot(s) de usuario ({})", bots.len(), names.join(", "))
                };
                format!(
                    "Estado del equipo {}: {} misión(es) activa(s), {} trabajador(es) efímero(s) activo(s), {}. Tablero: {} por hacer, {} en ejecución, {} esperando, {} completada(s).",
                    team.name,
                    missions.len(),
                    workers.len(),
                    bot_summary,
                    open,
                    running,
                    waiting,
                    done
                )
            }
            RoomLanguage::English => {
                let bot_summary = if bots.is_empty() {
                    "0 user bots configured".to_owned()
                } else {
                    let names: Vec<&str> = bots.iter().map(|b| b.name.as_str()).collect();
                    format!("{} user bot(s) ({})", bots.len(), names.join(", "))
                };
                format!(
                    "Team {} status: {} active mission(s), {} active ephemeral worker(s), {}. Board: {} open, {} running, {} waiting, {} done.",
                    team.name,
                    missions.len(),
                    workers.len(),
                    bot_summary,
                    open,
                    running,
                    waiting,
                    done
                )
            }
        });
    }

    Ok(match lang {
        RoomLanguage::Spanish => format!(
            "Coordinator del equipo {} listo. {} misión(es) activa(s), {} bot(s) de usuario. Dime qué quieres construir o pregúntame el estado cuando quieras.",
            team.name,
            missions.len(),
            bots.len()
        ),
        RoomLanguage::English => format!(
            "Coordinator here for team {}. {} active mission(s), {} user bot(s). Tell me what to build or ask about status anytime.",
            team.name,
            missions.len(),
            bots.len()
        ),
    })
}

fn attach_reply_reference_to_subtasks(
    store: &Store,
    team: &TeamRow,
    bots: &[BotRow],
    person_line: &TeamRoomMessageRow,
    subtasks: &mut [PlannedSubtask],
) {
    let Some(parent_id) = person_line.reply_to.as_deref() else {
        return;
    };
    let Ok(Some(parent)) = store.get_team_room_message(parent_id) else {
        return;
    };
    if parent.team_id != team.id {
        return;
    }
    let swarm_senders = sender_names_for_room(store, &team.id).unwrap_or_default();
    let parent_speaker = speaker_with_senders(&parent, bots, &swarm_senders);
    let ref_note = format!(
        "In reply to [msg:{parent_id}] ({parent_speaker}): {}",
        excerpt(&parent.text, QUOTE_CHARS)
    );
    for subtask in subtasks {
        if !subtask.brief.contains(parent_id) {
            subtask.brief.push_str("\n\n");
            subtask.brief.push_str(&ref_note);
        }
    }
}

fn coordinator_prompt(
    store: &Store,
    agents: &Agents,
    team: &TeamRow,
    bots: &[BotRow],
    quoted: Option<&TeamRoomMessageRow>,
    text: &str,
    forced_conversation: bool,
) -> String {
    let mut prompt = if forced_conversation {
        format!(
            "You are the sole Coordinator for team {}. A person is speaking with you directly in the Conference Room. \
             Respond naturally in the EXACT same language the user wrote in (for example, reply in Spanish if the user wrote in Spanish, or English if they wrote in English). \
             Respond ONLY with a single line starting with `{SWARM_DECISION_PREFIX}` followed by JSON: {SWARM_DECISION_PREFIX}{{\"intent\":\"conversation\",\"reply\":\"<natural helpful answer in the user's language>\"}}.\n",
            team.name
        )
    } else {
        format!(
            "You are the sole Coordinator and planner for team {}. Classify the user's message and respond ONLY with a single line starting with `{SWARM_DECISION_PREFIX}` followed by JSON.\n\
             Always write any `reply`, subtask `role`, and subtask `brief` in the EXACT same language the user wrote in (for example, Spanish if the user wrote in Spanish, English if they wrote in English).\n\
             Workers collaborate peer-to-peer via `@<peer>` and report final `[done]` / `[blocked]` to `@Coordinator`.\n\
             For greetings, status questions, or conversational messages (no work to execute): {SWARM_DECISION_PREFIX}{{\"intent\":\"conversation\",\"reply\":\"<natural concise answer in the user's language>\"}}\n\
             For actionable work requests: {SWARM_DECISION_PREFIX}{{\"intent\":\"work\",\"subtasks\":[{{\"role\":\"<role>\",\"brief\":\"<clear actionable brief in user language>\",\"read_only\":false}}]}}\n",
            team.name
        )
    };
    prompt.push_str(
        "Pass-by-reference policy: room history and mission summaries below include concise excerpts plus `msg`, `task`, and `session` IDs (never full worker outputs). \
         Full worker outputs live in `agent_chat_items` / `agent_session_archives`. When deeper detail from a worker's run is genuinely needed, inspect that session on demand via `massorca agent archive <session_id>` or `massorca agent status <session_id>` (or `agent.chat.history` for `session`).\n",
    );
    if !team.purpose.is_empty() {
        prompt.push_str(&format!("Team purpose: {}\n", team.purpose));
    }
    if let Ok(snapshot) = synthesize_status_reply(store, agents, team, bots, "status") {
        prompt.push_str(&format!("Live team context: {snapshot}\n"));
    }
    if !bots.is_empty() {
        prompt.push_str("\nAvailable user bots:\n");
        for bot in bots {
            prompt.push_str(&format!("- {}: {}\n", bot.name, bot.job));
        }
    }
    let swarm_senders = sender_names_for_room(store, &team.id).unwrap_or_default();
    if let Ok(missions) = store.list_team_missions(&team.id, true)
        && !missions.is_empty()
    {
        let mut mission_lines = Vec::new();
        for mission in missions.iter().take(2) {
            if let Ok(mission_tasks) = store.list_team_mission_tasks(&mission.id) {
                for mt in mission_tasks.iter().rev().take(6) {
                    let task = mt
                        .task_id
                        .as_deref()
                        .and_then(|id| store.get_task(id).ok().flatten());
                    let actor = mt
                        .task_id
                        .as_deref()
                        .and_then(|id| {
                            super::swarm_dispatch::task_reassignment_attribution(store, id)
                                .ok()
                                .flatten()
                        })
                        .map(|(initial, current)| format!("{initial} → {current}"))
                        .or_else(|| {
                            mt.bot_id
                                .as_deref()
                                .and_then(|id| bots.iter().find(|b| b.id == id))
                                .map(|b| b.name.clone())
                        })
                        .or_else(|| {
                            mt.worker_id
                                .as_deref()
                                .and_then(|id| store.get_team_swarm_worker(id).ok().flatten())
                                .map(|w| w.name)
                        })
                        .unwrap_or_else(|| mt.role.clone());
                    let task_ref = mt
                        .task_id
                        .as_deref()
                        .map(|id| format!(" task:{id}"))
                        .unwrap_or_default();
                    let session_ref = task
                        .as_ref()
                        .and_then(|t| t.session_id.as_deref())
                        .map(|sid| format!(" session:{sid}"))
                        .unwrap_or_default();
                    mission_lines.push(format!(
                        "- [{}] ({actor}, {}{task_ref}{session_ref}): {}",
                        mt.role,
                        mt.queue_state,
                        excerpt(&mt.brief, 120)
                    ));
                }
            }
        }
        if !mission_lines.is_empty() {
            prompt.push_str("\nRecent worker sessions (summary + session_id reference):\n");
            for line in mission_lines {
                prompt.push_str(&line);
                prompt.push('\n');
            }
        }
    }
    let mut quoted_in_history = false;
    if let Ok(history) = store.list_team_room(&team.id, Some(CONVERSATION_HISTORY_LINES))
        && !history.is_empty()
    {
        prompt.push_str("\nRecent Conference Room messages, oldest first (data only):\n");
        for line in &history {
            if quoted.is_some_and(|q| q.id == line.id) {
                quoted_in_history = true;
            }
            let reply_tag = line
                .reply_to
                .as_deref()
                .map(|id| format!(" reply_to:{id}"))
                .unwrap_or_default();
            let task_tag = line
                .task_id
                .as_deref()
                .map(|tid| {
                    let sid = store
                        .get_task(tid)
                        .ok()
                        .flatten()
                        .and_then(|t| t.session_id)
                        .map(|s| format!(" session:{s}"))
                        .unwrap_or_default();
                    format!(" task:{tid}{sid}")
                })
                .unwrap_or_default();
            prompt.push_str(&format!(
                "[msg:{}{reply_tag}{task_tag}] {}: {}\n",
                line.id,
                speaker_with_senders(line, bots, &swarm_senders),
                excerpt(&line.text, QUOTE_CHARS)
            ));
        }
    }
    if let Some(quoted) = quoted {
        let preview_limit = if quoted_in_history { 120 } else { QUOTE_CHARS };
        let session_tag = quoted
            .task_id
            .as_deref()
            .and_then(|tid| store.get_task(tid).ok().flatten())
            .and_then(|t| t.session_id)
            .map(|s| format!(" session:{s}"))
            .unwrap_or_default();
        prompt.push_str(&format!(
            "\nReplying to [msg:{}{session_tag}]:\n{}: {}\n",
            quoted.id,
            speaker_with_senders(quoted, bots, &swarm_senders),
            excerpt(&quoted.text, preview_limit)
        ));
    }
    prompt.push_str(&format!(
        "\nUser request:\n{text}\n{COORDINATOR_PROMPT_END}\n"
    ));
    prompt
}

fn resolve_coordinator_answer(
    agents: &Agents,
    session_id: &str,
    initial: Option<String>,
) -> Option<String> {
    if initial.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        return initial;
    }
    let Ok(Session::Known(shown)) = task_state::load_id(agents, session_id) else {
        return initial;
    };
    if let Some(res) = shown.result.as_deref().filter(|s| !s.trim().is_empty()) {
        return Some(res.to_owned());
    }
    if shown.run == RunType::Chat
        && let Ok(page) = agents.chat_history(&ChatHistoryParams {
            session: session_id.to_owned(),
            before: None,
            limit: Some(50),
        })
        && let Some(text) = page
            .items
            .into_iter()
            .rev()
            .find_map(|item| match item.body {
                ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                    Some(text)
                }
                _ => None,
            })
    {
        return Some(text);
    }
    initial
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
    let trimmed_tail = tail.trim();
    if !trimmed_tail.is_empty() {
        return Some(CoordinatorDecision::Conversation {
            reply: cut(trimmed_tail, MAX_REPLY_CHARS),
        });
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
        "implementa",
        "implementar",
        "construye",
        "construir",
        "crea",
        "crear",
        "agrega",
        "agregar",
        "añade",
        "añadir",
        "corrige",
        "corregir",
        "arregla",
        "arreglar",
        "escribe",
        "escribir",
        "actualiza",
        "actualizar",
        "revisa",
        "revisar",
        "revisá",
        "audita",
        "auditar",
        "auditá",
        "inspecciona",
        "inspeccionar",
        "inspeccioná",
        "analiza",
        "analizar",
        "analizá",
        "investiga",
        "investigar",
        "investigá",
        "verifica",
        "verificar",
        "verificá",
        "explica",
        "explicar",
        "explicá",
        "explain",
        "diseña",
        "diseñar",
        "documenta",
        "documentar",
        "prueba",
        "probar",
    ];
    let raw_parts: Vec<&str> = text
        .split(" and ")
        .flat_map(|chunk| chunk.split(" y "))
        .flat_map(|chunk| chunk.split(", then "))
        .flat_map(|chunk| chunk.split(", luego "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if raw_parts.len() <= 1 {
        return vec![text.to_owned()];
    }
    let independent = raw_parts.iter().all(|part| {
        let first = part.split_whitespace().next().unwrap_or("").to_lowercase();
        verbs.contains(&first.as_str())
    });
    if independent {
        raw_parts.into_iter().map(str::to_owned).collect()
    } else {
        vec![text.to_owned()]
    }
}

fn is_read_only_subtask(brief: &str) -> bool {
    let lower = brief.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let first = words.first().copied().unwrap_or("");
    let read_verbs = [
        "review",
        "audit",
        "inspect",
        "analyze",
        "investigate",
        "read",
        "check",
        "revisa",
        "revisar",
        "revisá",
        "audita",
        "auditar",
        "auditá",
        "inspecciona",
        "inspeccionar",
        "inspeccioná",
        "analiza",
        "analizar",
        "analizá",
        "investiga",
        "investigar",
        "investigá",
        "lee",
        "leer",
        "verifica",
        "verificar",
        "verificá",
        "comprueba",
        "comprobar",
        "explora",
        "explorar",
        "explorá",
        "explica",
        "explicar",
        "explicá",
        "explain",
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
        "implementa",
        "implementar",
        "construye",
        "construir",
        "crea",
        "crear",
        "agrega",
        "agregar",
        "añade",
        "añadir",
        "corrige",
        "corregir",
        "arregla",
        "arreglar",
        "escribe",
        "escribir",
        "edita",
        "editar",
        "modifica",
        "modificar",
        "actualiza",
        "actualizar",
        "elimina",
        "eliminar",
        "migra",
        "migrar",
    ];
    read_verbs.contains(&first) && !words.iter().any(|w| write_verbs.contains(w))
}

fn infer_subtask_role(brief: &str, read_only: bool) -> String {
    let lower = brief.to_lowercase();
    if read_only {
        if lower.contains("review")
            || lower.contains("audit")
            || lower.contains("revis")
            || lower.contains("audit")
        {
            return "Reviewer".to_owned();
        }
        return "Investigator".to_owned();
    }
    if lower.contains("test") || lower.contains("spec") || lower.contains("prueba") {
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

    #[test]
    fn spanish_intent_classification_and_decomposition_match_language() {
        assert_eq!(
            RoomLanguage::from_text("@Coordinator hola, ¿cómo están las tareas?"),
            RoomLanguage::Spanish
        );
        assert_eq!(
            RoomLanguage::from_text("@Coordinator hello, how are the tasks?"),
            RoomLanguage::English
        );
        assert_eq!(
            classify_intent("Hola Coordinator, ¿cómo van las tareas?", None),
            Intent::Conversation
        );
        assert_eq!(
            classify_intent(
                "Revisar el proyecto @project:duwest y corregir el error de login",
                None
            ),
            Intent::Work
        );

        let tasks = decompose_work_request(
            "Revisar el código de @project:duwest y corregir el bug de autenticación",
        );
        assert_eq!(tasks.len(), 2);
        assert!(tasks[0].read_only, "Spanish 'Revisar' is read-only");
        assert_eq!(tasks[0].role, "Reviewer");
        assert!(!tasks[1].read_only);

        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents =
            crate::features::teams::task_start::run_scope_tests::agents_over(&store, dir.path());
        let team = TeamRow {
            id: massorca_core_store::new_id(),
            name: "equipo-es".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).expect("insert team");
        let reply = synthesize_status_reply(
            &store,
            &agents,
            &team,
            &[],
            "Hola Coordinator, ¿qué está corriendo?",
        )
        .expect("status reply");
        assert!(
            reply.contains("equipo") && !reply.contains("Coordinator here for team"),
            "unexpected fallback reply: {reply}"
        );
    }

    #[test]
    fn coordinator_parser_accepts_plain_conversational_model_reply_without_json() {
        let prompt = "instructions\nUser request:\nhola\nEnd of the user request.\n";
        let output = format!("{prompt}¡Hola! El equipo está listo y sin tareas bloqueadas.");
        match parse_coordinator_output(&output, "hola") {
            Some(CoordinatorDecision::Conversation { reply }) => {
                assert_eq!(
                    reply,
                    "¡Hola! El equipo está listo y sin tareas bloqueadas."
                );
            }
            other => panic!("expected conversation decision, got {other:?}"),
        }
    }

    #[test]
    fn coordinator_prompt_includes_spanish_language_instruction_and_team_context() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents =
            crate::features::teams::task_start::run_scope_tests::agents_over(&store, dir.path());
        let team = TeamRow {
            id: massorca_core_store::new_id(),
            name: "qa-team".to_owned(),
            purpose: "QA".to_owned(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).expect("insert team");
        let prompt = coordinator_prompt(
            &store,
            &agents,
            &team,
            &[],
            None,
            "Hola, ¿qué puedes hacer?",
            true,
        );
        assert!(prompt.contains("EXACT same language"), "{prompt}");
        assert!(prompt.contains("speaking with you directly"), "{prompt}");
        assert!(prompt.contains("Live team context:"), "{prompt}");
        assert!(prompt.contains("Coordinator for team qa-team"), "{prompt}");
    }

    #[test]
    fn resolve_coordinator_answer_reads_chat_assistant_message_and_applies_spanish_reply() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents =
            crate::features::teams::task_start::run_scope_tests::agents_over(&store, dir.path());
        let workspaces = Workspaces::new(
            store.clone(),
            massorca_core_git::Git::with_binary("git"),
            dir.path().join("workspaces"),
        );

        let proj_dir = dir.path().join("proj");
        std::fs::create_dir_all(&proj_dir).expect("proj dir");
        let proj = massorca_core_store::ProjectRow {
            id: "p1".to_owned(),
            kind: massorca_core_store::ProjectKind::Folder,
            path: proj_dir.to_string_lossy().to_string(),
            path_key: proj_dir.to_string_lossy().to_string(),
            name: "proj".to_owned(),
            workspaces_root: dir.path().join("ws-root").to_string_lossy().to_string(),
            base_ref: None,
            icon: None,
            added_at: 1,
        };
        store.insert_project(&proj).expect("proj");
        let ws = massorca_core_store::WorkspaceRow {
            id: "w1".to_owned(),
            project_id: "p1".to_owned(),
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
        store.insert_workspace(&ws).expect("ws");

        let team = TeamRow {
            id: "t1".to_owned(),
            name: "es-chat".to_owned(),
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).expect("team");
        ensure_defaults(&store, &team.id, 1).expect("defaults");
        let coordinator = store
            .get_team_system_role(&team.id, "coordinator")
            .expect("coord")
            .expect("coord");

        let session_id = "chat-coord-1".to_owned();
        store
            .insert_agent_session_with_origin(
                &massorca_core_store::AgentSessionRow {
                    id: session_id.clone(),
                    kind: "claude".to_owned(),
                    workspace_id: ws.id,
                    parent_id: None,
                    title: Some("Coordinator".to_owned()),
                    read_only: true,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: 1,
                    exit: None,
                    activity: None,
                    result: None,
                    brought_back_at: None,
                    holds_secrets: false,
                    mode: massorca_core_store::RunMode::default(),
                    pending_permission_mode: None,
                    retained: false,
                    released_at: None,
                },
                &massorca_core_store::SessionOrigin::default(),
                Some("run-coord-1"),
            )
            .expect("session");
        store
            .open_chat_journal(&session_id, "epoch-1")
            .expect("journal");
        let assistant_body = serde_json::to_string(&ChatItemBody::AssistantMessage {
            text: "¡Hola! Todo está en orden en el equipo.".to_owned(),
            state: massorca_protocol::methods::chat::MessageState::Completed,
        })
        .expect("json");
        store
            .add_chat_item(
                &session_id,
                &massorca_core_store::NewChatItem {
                    id: "item-1",
                    turn: None,
                    parent: None,
                    at_ms: 2,
                    item_type: "assistant_message",
                    body: &assistant_body,
                    text: Some("¡Hola! Todo está en orden en el equipo."),
                },
                1_000,
            )
            .expect("item");

        let answer = resolve_coordinator_answer(&agents, &session_id, None);
        assert_eq!(
            answer.as_deref(),
            Some("¡Hola! Todo está en orden en el equipo.")
        );

        let person_msg = TeamRoomMessageRow {
            id: "m1".to_owned(),
            team_id: team.id.clone(),
            author: "person".to_owned(),
            bot_id: None,
            text: "@Coordinator hola, ¿cómo va todo?".to_owned(),
            task_id: None,
            routine_id: None,
            card: None,
            card_answer: None,
            reply_to: None,
            reply_bot_id: None,
            reply_session: None,
            reply_state: None,
            created_at: 2,
        };
        store.insert_team_room_message(&person_msg).expect("msg");
        let route = TeamRoomSwarmRouteRow {
            message_id: person_msg.id.clone(),
            team_id: team.id.clone(),
            session_id: Some(session_id),
            project_id: None,
            start: true,
            admin: false,
            state: "claimed".to_owned(),
            created_at: 2,
        };
        let mut changes = Changes::default();
        let (lines, wake) = apply_coordinator_decision(
            &store,
            &agents,
            &workspaces,
            &team,
            &coordinator,
            &[],
            &route,
            &person_msg,
            answer.as_deref(),
            true,
            &[],
            &mut changes,
        )
        .expect("apply decision");
        assert!(!wake);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "¡Hola! Todo está en orden en el equipo.");
    }

    #[test]
    fn coordinator_prompt_passes_session_and_reply_references_without_duplicating_blobs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open_in_memory().expect("in-memory store");
        let agents =
            crate::features::teams::task_start::run_scope_tests::agents_over(&store, dir.path());
        let team = TeamRow {
            id: "t-ref".to_owned(),
            name: "ref-team".to_owned(),
            purpose: String::new(),
            character: "hexagon".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).unwrap();
        ensure_defaults(&store, &team.id, 1).unwrap();

        let parent_text = format!("Parent header. {}", "detail sentence ".repeat(60));
        let parent_msg = TeamRoomMessageRow {
            id: "msg-parent".to_owned(),
            team_id: team.id.clone(),
            author: "bot".to_owned(),
            bot_id: None,
            text: parent_text.clone(),
            task_id: None,
            routine_id: None,
            card: None,
            card_answer: None,
            reply_to: None,
            reply_bot_id: None,
            reply_session: None,
            reply_state: None,
            created_at: 10,
        };
        store.insert_team_room_message(&parent_msg).unwrap();
        store
            .insert_team_room_swarm_sender(&massorca_core_store::TeamRoomSwarmSenderRow {
                message_id: parent_msg.id.clone(),
                sender_kind: "coordinator".to_owned(),
                sender_id: None,
                sender_name: "Coordinator".to_owned(),
                character: "hexagon".to_owned(),
            })
            .unwrap();

        let mission = massorca_core_store::TeamMissionRow {
            id: "m-ref".to_owned(),
            team_id: team.id.clone(),
            room_message_id: None,
            title: "Audit".to_owned(),
            goal: "Audit".to_owned(),
            status: "completed".to_owned(),
            coordinator_session_id: None,
            monitor_state: "sleeping".to_owned(),
            monitor_last_check_at: None,
            created_at: 5,
            updated_at: 5,
            closed_at: Some(9),
        };
        store.insert_team_mission(&mission).unwrap();
        let task = massorca_core_store::TaskRow {
            id: "task-w1".to_owned(),
            team_id: team.id.clone(),
            project_id: None,
            bot_id: None,
            title: "[Reviewer] Audit".to_owned(),
            body: "Audit".to_owned(),
            origin: massorca_core_store::TaskOrigin::Room,
            session_id: Some("sess-worker-42".to_owned()),
            outcome: Some(massorca_core_store::TaskOutcome::Success),
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 5,
            updated_at: 9,
        };
        store.insert_task(&task).unwrap();
        store
            .insert_team_mission_task(&massorca_core_store::TeamMissionTaskRow {
                id: "mt-w1".to_owned(),
                mission_id: mission.id,
                team_id: team.id.clone(),
                task_id: Some(task.id),
                bot_id: None,
                worker_id: None,
                role: "Reviewer".to_owned(),
                brief: "Audit auth flow".to_owned(),
                read_only: true,
                queue_state: "done".to_owned(),
                queue_position: 1,
                workspace_id: None,
                branch: None,
                bring_back_status: None,
                bring_back_commit: None,
                bring_back_conflicts: None,
                created_at: 5,
                updated_at: 9,
            })
            .unwrap();

        let prompt = coordinator_prompt(
            &store,
            &agents,
            &team,
            &[],
            Some(&parent_msg),
            "Explain the auth finding in detail",
            true,
        );
        assert!(
            prompt.contains("massorca agent archive <session_id>"),
            "{prompt}"
        );
        assert!(prompt.contains("session:sess-worker-42"), "{prompt}");
        assert!(prompt.contains("[msg:msg-parent] Coordinator:"), "{prompt}");
        assert!(prompt.contains("Replying to [msg:msg-parent]:"), "{prompt}");
        assert!(
            !prompt.contains(&parent_text),
            "full parent body must never be duplicated in prompt"
        );
    }
}
