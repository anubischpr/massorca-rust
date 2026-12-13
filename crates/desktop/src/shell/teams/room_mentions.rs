//! Mention suggestions of the Conference room composer (bt-conference-room, AUTO-13): while the active word
//! starts with `@`, the service's `team.room_mentions` and local Swarm roles/workers name what it can reach
//! (bots, teams, projects and files), rendered through the shared `Composer` `@` mentions popover.

use std::ops::Range;

use gpui::{App, Context, Entity, SharedString};
use massorca_protocol::methods::team_room::{RoomMention, RoomMentionKind, TeamRoomMentionsParams};
use massorca_protocol::methods::teams::{SwarmWorkerStatus, SystemRoleKind, TeamCharacter};
use massorca_ui::IconName;
use massorca_ui::components::composer::{Composer, MentionItem, MentionKind};
use massorca_ui::components::team_character::{CharacterState, TeamShape};
use massorca_ui::components::text_editing::layout::{
    InlinePillIcon, InlinePillSpec, InlinePillTone,
};

use super::super::Shell;
use super::{
    bot_character_state, coordinator_character_state, monitor_character_state, swarm_shape,
    swarm_worker_character_state, team_shape,
};
use crate::model::teams::{BotId, Team, TeamId, swarm_to_team_character};
use crate::service::TeamIds;

/// Effective character for `team`, governed by its Coordinator system role when present.
pub(super) fn effective_team_character(team: &Team) -> TeamCharacter {
    team.system_role(SystemRoleKind::Coordinator)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != TeamCharacter::Unknown)
        .unwrap_or(team.character)
}

/// Kind of inline `@` mention recognized inside a Conference Room message body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RoomInlineMentionKind {
    Project,
    File,
    Team,
    Coordinator {
        character: TeamCharacter,
    },
    Monitor {
        character: TeamCharacter,
    },
    Bot {
        bot_id: Option<BotId>,
        character: TeamCharacter,
    },
    Worker {
        worker_id: Option<String>,
        character: TeamCharacter,
    },
}

/// One parsed inline `@` mention token inside a Conference Room message body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedRoomMention {
    pub(super) range: Range<usize>,
    pub(super) name: String,
    pub(super) kind: RoomInlineMentionKind,
}

/// Parses recognized inline `@` mentions (`@project:<name>`, `@file:<path>`, `@team:<name>`,
/// `@Coordinator`, `@Monitor`, `@<bot>`, `@<worker>`) from `text` against `team`.
pub(super) fn parse_room_inline_mentions(text: &str, team: &Team) -> Vec<ParsedRoomMention> {
    let mut out = Vec::new();
    let mut cursor = 0usize;

    while let Some(rel_at) = text[cursor..].find('@') {
        let at = cursor + rel_at;
        let leading_ok = at == 0
            || text[..at]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_alphanumeric() && !matches!(ch, '_' | '.' | '-' | '/'));
        if !leading_ok {
            cursor = at + 1;
            continue;
        }

        let after_at = &text[at + 1..];
        let raw_len = after_at.find(char::is_whitespace).unwrap_or(after_at.len());
        let trimmed = after_at[..raw_len]
            .trim_end_matches([',', ';', ':', ')', ']', '"', '\'', '!', '?', '.', '*']);
        if trimmed.is_empty() {
            cursor = at + 1;
            continue;
        }

        if let Some((name, kind)) = classify_room_mention_body(trimmed, team) {
            let end = at + 1 + trimmed.len();
            out.push(ParsedRoomMention {
                range: at..end,
                name,
                kind,
            });
            cursor = end;
            continue;
        }

        if let Some((matched_len, name, kind)) = match_multiword_participant(after_at, team) {
            let end = at + 1 + matched_len;
            out.push(ParsedRoomMention {
                range: at..end,
                name,
                kind,
            });
            cursor = end;
            continue;
        }

        cursor = at + 1;
    }

    out
}

fn strip_prefix_ascii_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if text.len() < prefix.len() {
        return None;
    }
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

fn monitor_character(team: &Team) -> TeamCharacter {
    team.system_role(SystemRoleKind::Monitor)
        .map(|r| swarm_to_team_character(r.character))
        .filter(|c| *c != TeamCharacter::Unknown)
        .unwrap_or(TeamCharacter::Diamond)
}

fn find_swarm_worker<'a>(
    team: &'a Team,
    name: &str,
) -> Option<&'a massorca_protocol::methods::teams::SwarmWorker> {
    let swarm = team.swarm.as_ref()?;
    swarm
        .active_workers
        .iter()
        .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
        .find(|w| w.name.eq_ignore_ascii_case(name))
}

fn classify_room_mention_body(body: &str, team: &Team) -> Option<(String, RoomInlineMentionKind)> {
    if let Some(name) = strip_prefix_ascii_ci(body, "project:").filter(|n| !n.is_empty()) {
        return Some((name.to_owned(), RoomInlineMentionKind::Project));
    }
    if let Some(path) = strip_prefix_ascii_ci(body, "file:").filter(|p| !p.is_empty()) {
        return Some((path.to_owned(), RoomInlineMentionKind::File));
    }
    if let Some(name) = strip_prefix_ascii_ci(body, "team:").filter(|n| !n.is_empty()) {
        return Some((name.to_owned(), RoomInlineMentionKind::Team));
    }
    if body.eq_ignore_ascii_case("coordinator") {
        return Some((
            "Coordinator".to_owned(),
            RoomInlineMentionKind::Coordinator {
                character: effective_team_character(team),
            },
        ));
    }
    if body.eq_ignore_ascii_case("monitor") {
        return Some((
            "Monitor".to_owned(),
            RoomInlineMentionKind::Monitor {
                character: monitor_character(team),
            },
        ));
    }
    if let Some(bot) = team.bots.iter().find(|b| b.name.eq_ignore_ascii_case(body)) {
        return Some((
            bot.name.clone(),
            RoomInlineMentionKind::Bot {
                bot_id: Some(bot.id),
                character: bot.character,
            },
        ));
    }
    if let Some(worker) = find_swarm_worker(team, body) {
        return Some((
            worker.name.clone(),
            RoomInlineMentionKind::Worker {
                worker_id: Some(worker.id.clone()),
                character: swarm_to_team_character(worker.character),
            },
        ));
    }
    None
}

fn match_multiword_participant(
    after_at: &str,
    team: &Team,
) -> Option<(usize, String, RoomInlineMentionKind)> {
    let mut best: Option<(usize, String, RoomInlineMentionKind)> = None;
    let is_boundary = |rest: &str| {
        rest.is_empty()
            || rest.chars().next().is_some_and(|ch| {
                ch.is_whitespace()
                    || matches!(
                        ch,
                        ',' | ';' | ':' | ')' | ']' | '"' | '\'' | '!' | '?' | '.' | '*'
                    )
            })
    };

    for bot in &team.bots {
        if let Some(rest) = strip_prefix_ascii_ci(after_at, &bot.name)
            && is_boundary(rest)
            && best
                .as_ref()
                .is_none_or(|(len, _, _)| bot.name.len() > *len)
        {
            best = Some((
                bot.name.len(),
                bot.name.clone(),
                RoomInlineMentionKind::Bot {
                    bot_id: Some(bot.id),
                    character: bot.character,
                },
            ));
        }
    }
    if let Some(swarm) = &team.swarm {
        for worker in swarm
            .active_workers
            .iter()
            .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
        {
            if let Some(rest) = strip_prefix_ascii_ci(after_at, &worker.name)
                && is_boundary(rest)
                && best
                    .as_ref()
                    .is_none_or(|(len, _, _)| worker.name.len() > *len)
            {
                best = Some((
                    worker.name.len(),
                    worker.name.clone(),
                    RoomInlineMentionKind::Worker {
                        worker_id: Some(worker.id.clone()),
                        character: swarm_to_team_character(worker.character),
                    },
                ));
            }
        }
    }
    best
}

/// Tracks the last mention query sent for a team so stale RPC answers are dropped.
#[derive(Debug, Default)]
pub(in crate::shell) struct MentionSuggestions {
    asked: Option<(TeamId, String)>,
}

impl Shell {
    /// Drives the shared `Composer` mentions popover for `team`'s room while an `@` query is active.
    pub(in crate::shell) fn suggest_mentions(
        &mut self,
        team: TeamId,
        query: Option<String>,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let Some(query) = query else {
            self.room_page.mentions.asked = None;
            composer.update(cx, |composer, cx| {
                composer.set_mention_loading(false, cx);
                composer.set_mention_suggestions(Vec::new(), cx);
            });
            return;
        };
        let asked = Some((team, query.clone()));
        if self.room_page.mentions.asked == asked {
            return;
        }
        self.room_page.mentions.asked = asked.clone();

        let swarm_mentions = self.swarm_mention_suggestions(team, &query);
        let immediate_mentions = if self.service.is_none() {
            merge_mentions(
                self.local_bot_mentions(team, &query),
                swarm_mentions.clone(),
            )
        } else {
            swarm_mentions.clone()
        };
        let immediate_items = self.room_mention_items(team, &immediate_mentions, cx);
        let has_service = self.service.is_some() && self.team_key(team, cx).is_some();
        let loading = has_service && immediate_items.is_empty();
        composer.update(cx, |composer, cx| {
            composer.set_mention_loading(loading, cx);
            composer.set_mention_suggestions(immediate_items, cx);
        });

        let (Some(service), Some(key)) = (self.service.clone(), self.team_key(team, cx)) else {
            return;
        };
        let params = TeamRoomMentionsParams {
            team: key,
            query,
            limit: Some(8),
        };
        let composer = composer.clone();
        cx.spawn(async move |this, cx| {
            let answer = service.team_room_mentions(params).await;
            this.update(cx, |shell, cx| {
                // An answer for a word no longer typed is dropped.
                if shell.room_page.mentions.asked == asked {
                    let server = answer.map(|found| found.mentions).unwrap_or_default();
                    let merged = merge_mentions(server, swarm_mentions);
                    let items = shell.room_mention_items(team, &merged, cx);
                    composer.update(cx, |composer, cx| {
                        composer.set_mention_loading(false, cx);
                        composer.set_mention_suggestions(items, cx);
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    /// Permanent user bots matching `query` when no connected service is backing the room.
    fn local_bot_mentions(&self, team: TeamId, query: &str) -> Vec<RoomMention> {
        let Some(team_data) = self.model.teams().team(team) else {
            return Vec::new();
        };
        let lower = query.to_ascii_lowercase();
        if lower.starts_with("team:") || lower.starts_with("project:") || lower.starts_with("file:")
        {
            return Vec::new();
        }
        team_data
            .bots
            .iter()
            .filter(|bot| {
                bot.name.to_ascii_lowercase().contains(&lower)
                    || bot.role.to_ascii_lowercase().contains(&lower)
            })
            .map(|bot| RoomMention {
                kind: RoomMentionKind::Bot,
                id: format!("local-bot-{}", bot.id.0),
                label: bot.name.clone(),
                insert: format!("@{}", bot.name),
                project: None,
            })
            .collect()
    }

    /// Swarm participants (`@Coordinator`, `@Monitor`, active ephemeral workers) matching `query`.
    fn swarm_mention_suggestions(&self, team: TeamId, query: &str) -> Vec<RoomMention> {
        let teams = self.model.teams();
        let Some(team_data) = teams.team(team) else {
            return Vec::new();
        };
        if !teams.is_swarm_offered() && team_data.swarm.is_none() {
            return Vec::new();
        }
        let lower = query.to_ascii_lowercase();
        if lower.starts_with("team:") || lower.starts_with("project:") || lower.starts_with("file:")
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for (id, label) in [
            ("coordinator".to_owned(), "Coordinator".to_owned()),
            ("monitor".to_owned(), "Monitor".to_owned()),
        ] {
            if label.to_ascii_lowercase().contains(&lower) {
                out.push(RoomMention {
                    kind: RoomMentionKind::Bot,
                    id,
                    label: label.clone(),
                    insert: format!("@{label}"),
                    project: None,
                });
            }
        }
        if let Some(swarm) = &team_data.swarm {
            for worker in &swarm.active_workers {
                if matches!(worker.status, SwarmWorkerStatus::Archived) {
                    continue;
                }
                if worker.name.to_ascii_lowercase().contains(&lower)
                    || worker.role.to_ascii_lowercase().contains(&lower)
                {
                    out.push(RoomMention {
                        kind: RoomMentionKind::Bot,
                        id: worker.id.clone(),
                        label: worker.name.clone(),
                        insert: format!("@{}", worker.name),
                        project: None,
                    });
                }
            }
        }
        out
    }

    fn room_mention_items(
        &self,
        team_id: TeamId,
        mentions: &[RoomMention],
        cx: &App,
    ) -> Vec<MentionItem> {
        let team = self.model.teams().team(team_id);
        let ids = &self.store.read(cx).state().team_ids;
        mentions
            .iter()
            .map(|mention| room_mention_to_item(mention, team, ids))
            .collect()
    }
}

/// Converts a protocol `RoomMention` into a `Composer` [`MentionItem`], attaching the bot/role's
/// `TeamCharacterMark` shape and live state when referencing a bot, Coordinator, Monitor, or worker.
pub(in crate::shell) fn room_mention_to_item(
    mention: &RoomMention,
    team: Option<&Team>,
    ids: &TeamIds,
) -> MentionItem {
    match mention.kind {
        RoomMentionKind::Bot => {
            if let Some((shape, state, detail)) = resolve_bot_character(mention, team, ids) {
                let mut item = MentionItem::bot(
                    mention.id.clone(),
                    mention.label.clone(),
                    mention.insert.clone(),
                    shape,
                    state,
                );
                if let Some(detail) = detail {
                    item = item.detail(detail);
                }
                item
            } else {
                MentionItem::new(
                    mention.id.clone(),
                    MentionKind::Bot(None),
                    mention.label.clone(),
                    mention.insert.clone(),
                )
            }
        }
        RoomMentionKind::Team => MentionItem::new(
            mention.id.clone(),
            MentionKind::Team,
            mention.label.clone(),
            mention.insert.clone(),
        )
        .detail("Team"),
        RoomMentionKind::Project => MentionItem::new(
            mention.id.clone(),
            MentionKind::Project,
            mention.label.clone(),
            mention.insert.clone(),
        )
        .detail("Project"),
        RoomMentionKind::File | RoomMentionKind::Unknown => {
            let kind = if mention.kind == RoomMentionKind::File
                && (mention.insert.ends_with('/') || mention.label.ends_with('/'))
            {
                MentionKind::Folder
            } else {
                MentionKind::File
            };
            let mut item = MentionItem::new(
                mention.id.clone(),
                kind,
                mention.label.clone(),
                mention.insert.clone(),
            );
            if let Some(project) = &mention.project {
                item = item.detail(project.clone());
            }
            item
        }
    }
}

fn resolve_bot_character(
    mention: &RoomMention,
    team: Option<&Team>,
    ids: &TeamIds,
) -> Option<(TeamShape, CharacterState, Option<String>)> {
    let team = team?;
    if mention.id.eq_ignore_ascii_case("coordinator")
        || mention.insert.eq_ignore_ascii_case("@Coordinator")
    {
        let shape = team_shape(effective_team_character(team));
        return Some((
            shape,
            coordinator_character_state(team),
            Some("Swarm coordinator".to_owned()),
        ));
    }
    if mention.id.eq_ignore_ascii_case("monitor") || mention.insert.eq_ignore_ascii_case("@Monitor")
    {
        let shape = team
            .system_role(SystemRoleKind::Monitor)
            .map(|r| swarm_shape(r.character))
            .unwrap_or(TeamShape::Diamond);
        return Some((
            shape,
            monitor_character_state(team),
            Some("Swarm monitor".to_owned()),
        ));
    }
    if let Some(worker) = team.swarm.as_ref().and_then(|swarm| {
        let handle = mention.insert.trim_start_matches('@');
        swarm
            .active_workers
            .iter()
            .find(|w| w.id == mention.id || w.name.eq_ignore_ascii_case(handle))
    }) {
        return Some((
            swarm_shape(worker.character),
            swarm_worker_character_state(worker.status, team.reach),
            Some(format!("Worker · {}", worker.role)),
        ));
    }
    let bot = ids
        .get(&mention.id)
        .map(BotId)
        .and_then(|id| team.bot(id))
        .or_else(|| {
            let handle = mention.insert.trim_start_matches('@');
            team.bots.iter().find(|b| {
                b.name.eq_ignore_ascii_case(&mention.label) || b.name.eq_ignore_ascii_case(handle)
            })
        })?;
    let detail = if team.lead == Some(bot.id) {
        if bot.role.is_empty() {
            Some("Lead bot".to_owned())
        } else {
            Some(format!("Lead bot · {}", bot.role))
        }
    } else if !bot.role.is_empty() {
        Some(bot.role.clone())
    } else {
        None
    };
    Some((
        team_shape(bot.character),
        bot_character_state(team, bot.id),
        detail,
    ))
}

/// Converts parsed Conference Room inline mentions into shared [`InlinePillSpec`] pills,
/// numbering pill selectors sequentially starting from `start_index`.
pub(in crate::shell) fn room_inline_pill_specs_from(
    line_id: &str,
    start_index: usize,
    mentions: &[ParsedRoomMention],
    team: &Team,
) -> Vec<InlinePillSpec> {
    mentions
        .iter()
        .enumerate()
        .map(|(offset, mention)| {
            let idx = start_index + offset;
            let id = SharedString::from(format!("room-{line_id}-{idx}"));
            let pill_selector = Some(SharedString::from(format!(
                "room-inline-mention-{line_id}-{idx}"
            )));
            let kind_selector = Some(SharedString::from(format!(
                "room-inline-mention-kind-{line_id}-{idx}"
            )));
            let char_selector = || {
                Some(SharedString::from(format!(
                    "room-inline-mention-char-{line_id}-{idx}"
                )))
            };
            let icon_selector = || {
                Some(SharedString::from(format!(
                    "room-inline-mention-icon-{line_id}-{idx}"
                )))
            };
            let (icon, icon_sel, kind, tone) = match &mention.kind {
                RoomInlineMentionKind::Project => (
                    InlinePillIcon::Icon(IconName::Folder),
                    icon_selector(),
                    "Project",
                    InlinePillTone::Neutral,
                ),
                RoomInlineMentionKind::File => (
                    InlinePillIcon::File(mention.name.clone().into()),
                    Some(SharedString::from(format!(
                        "room-inline-mention-file-icon-{line_id}-{idx}"
                    ))),
                    "File",
                    InlinePillTone::Neutral,
                ),
                RoomInlineMentionKind::Team => (
                    InlinePillIcon::Icon(IconName::Users),
                    icon_selector(),
                    "Team",
                    InlinePillTone::Info,
                ),
                RoomInlineMentionKind::Coordinator { character } => (
                    InlinePillIcon::Character {
                        shape: team_shape(*character),
                        state: coordinator_character_state(team),
                    },
                    char_selector(),
                    "Swarm",
                    InlinePillTone::Accent,
                ),
                RoomInlineMentionKind::Monitor { character } => (
                    InlinePillIcon::Character {
                        shape: team_shape(*character),
                        state: monitor_character_state(team),
                    },
                    char_selector(),
                    "Swarm",
                    InlinePillTone::Info,
                ),
                RoomInlineMentionKind::Bot { bot_id, character } => (
                    InlinePillIcon::Character {
                        shape: team_shape(*character),
                        state: bot_id
                            .map_or(CharacterState::Idle, |id| bot_character_state(team, id)),
                    },
                    char_selector(),
                    "Bot",
                    InlinePillTone::Accent,
                ),
                RoomInlineMentionKind::Worker {
                    worker_id,
                    character,
                } => {
                    let state = team
                        .swarm
                        .as_ref()
                        .and_then(|swarm| {
                            swarm
                                .active_workers
                                .iter()
                                .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                                .find(|w| {
                                    worker_id.as_deref().is_some_and(|wid| w.id == wid)
                                        || w.name.eq_ignore_ascii_case(&mention.name)
                                })
                                .map(|w| swarm_worker_character_state(w.status, team.reach))
                        })
                        .unwrap_or(CharacterState::Idle);
                    (
                        InlinePillIcon::Character {
                            shape: team_shape(*character),
                            state,
                        },
                        char_selector(),
                        "Worker",
                        InlinePillTone::Neutral,
                    )
                }
            };
            InlinePillSpec {
                range: mention.range.clone(),
                id,
                icon,
                name: mention.name.clone().into(),
                kind: kind.into(),
                tone,
                description: None,
                pill_selector,
                icon_selector: icon_sel,
                kind_selector,
                click_target: None,
            }
        })
        .collect()
}

/// Merges server-returned mentions with local Swarm mentions without duplicate inserts.
fn merge_mentions(mut server: Vec<RoomMention>, swarm: Vec<RoomMention>) -> Vec<RoomMention> {
    for mention in swarm {
        if !server
            .iter()
            .any(|existing| existing.insert.eq_ignore_ascii_case(&mention.insert))
        {
            server.push(mention);
        }
    }
    server
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::shell::HostReach;
    use crate::model::teams::{Bot, SampleTeamsSource, TeamsSource};
    use massorca_protocol::methods::teams::{
        MonitorState, SwarmCharacter, SwarmWorker, TeamCharacter, TeamLaneQueue, TeamSwarmConfig,
        TeamSwarmState, TeamSystemRole,
    };
    use massorca_ui::components::composer::MentionCharacter;

    fn sample_team() -> Team {
        let mut team = SampleTeamsSource.teams().teams()[0].clone();
        team.character = TeamCharacter::Blob;
        team.tasks.clear();
        team.projects.clear();
        team.bots = vec![Bot {
            id: BotId(1),
            name: "Mara".into(),
            role: "Reviewer".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            agent: None,
            kind_unavailable: None,
            skills: Vec::new(),
            character: TeamCharacter::Hexagon,
        }];
        team.lead = Some(BotId(1));
        team.reach = HostReach::Connected;
        team.swarm = Some(TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 3,
                updated_at_ms: 1,
            },
            system_roles: vec![
                TeamSystemRole {
                    id: "t1:coordinator".into(),
                    team_id: "t1".into(),
                    role: SystemRoleKind::Coordinator,
                    character: SwarmCharacter::Triangle,
                    kind: "claude".into(),
                    model: None,
                    effort: None,
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
                TeamSystemRole {
                    id: "t1:monitor".into(),
                    team_id: "t1".into(),
                    role: SystemRoleKind::Monitor,
                    character: SwarmCharacter::Diamond,
                    kind: "claude".into(),
                    model: None,
                    effort: None,
                    enabled: true,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                },
            ],
            monitor_state: MonitorState::Awake,
            missions: Vec::new(),
            active_workers: vec![SwarmWorker {
                id: "w1".into(),
                team_id: "t1".into(),
                mission_id: "m1".into(),
                name: "parser-worker".into(),
                role: "Parser".into(),
                brief: "Parse logs".into(),
                character: SwarmCharacter::Square,
                kind: "claude".into(),
                model: None,
                effort: None,
                read_only: false,
                status: SwarmWorkerStatus::Running,
                task_id: None,
                session_id: None,
                workspace_id: None,
                branch: None,
                bring_back: None,
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: Vec::new(),
        });
        team
    }

    #[test]
    fn maps_bot_coordinator_monitor_worker_team_project_and_file_mentions() {
        let team = sample_team();
        let mut ids = TeamIds::default();
        let mut record = crate::service::fixtures::team("t1", "Desarrollo");
        record.bots.push(massorca_protocol::methods::teams::Bot {
            id: "b1".into(),
            team_id: "t1".into(),
            name: "Mara".into(),
            job: "Reviewer".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: true,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Hexagon,
        });
        ids.register(&record);
        let mapped_bot_id = ids.get("b1").expect("registered bot id");
        let mut team = team;
        team.bots[0].id = BotId(mapped_bot_id);
        team.lead = Some(BotId(mapped_bot_id));

        let coord = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Bot,
                id: "coordinator".into(),
                label: "Coordinator".into(),
                insert: "@Coordinator".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(
            coord.kind,
            MentionKind::Bot(Some(MentionCharacter {
                shape: TeamShape::Triangle,
                state: CharacterState::Working,
            }))
        );

        let monitor = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Bot,
                id: "monitor".into(),
                label: "Monitor".into(),
                insert: "@Monitor".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(
            monitor.kind,
            MentionKind::Bot(Some(MentionCharacter {
                shape: TeamShape::Diamond,
                state: CharacterState::Working,
            }))
        );

        let bot = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Bot,
                id: "b1".into(),
                label: "Mara".into(),
                insert: "@Mara".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(
            bot.kind,
            MentionKind::Bot(Some(MentionCharacter {
                shape: TeamShape::Hexagon,
                state: CharacterState::Idle,
            }))
        );
        assert_eq!(bot.detail.as_deref(), Some("Lead bot · Reviewer"));

        let worker = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Bot,
                id: "w1".into(),
                label: "parser-worker (Parser)".into(),
                insert: "@parser-worker".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(
            worker.kind,
            MentionKind::Bot(Some(MentionCharacter {
                shape: TeamShape::Square,
                state: CharacterState::Working,
            }))
        );

        let team_item = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Team,
                id: "t2".into(),
                label: "Design".into(),
                insert: "@team:Design".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(team_item.kind, MentionKind::Team);

        let project_item = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::Project,
                id: "p1".into(),
                label: "API".into(),
                insert: "@project:API".into(),
                project: None,
            },
            Some(&team),
            &ids,
        );
        assert_eq!(project_item.kind, MentionKind::Project);

        let file_item = room_mention_to_item(
            &RoomMention {
                kind: RoomMentionKind::File,
                id: "src/main.rs".into(),
                label: "src/main.rs".into(),
                insert: "@file:src/main.rs".into(),
                project: Some("API".into()),
            },
            Some(&team),
            &ids,
        );
        assert_eq!(file_item.kind, MentionKind::File);
        assert_eq!(file_item.detail.as_deref(), Some("API"));
    }

    #[test]
    fn parse_room_inline_mentions_extracts_all_kinds_and_ignores_emails_and_unknown_handles() {
        let mut team = sample_team();
        let bot_name = team.bots[0].name.clone();
        let bot_id = team.bots[0].id;
        let bot_char = team.bots[0].character;
        team.swarm.as_mut().unwrap().system_roles[0].character = SwarmCharacter::Hexagon;

        let text = format!(
            "Check @project:duwest, (@file:src/main.rs), @team:Core, @Coordinator: ask @{bot_name}, @Monitor, and @parser-worker.\nIgnore user@example.com and @unknown."
        );
        let parsed = parse_room_inline_mentions(&text, &team);
        let extracted: Vec<(&str, &str, RoomInlineMentionKind)> = parsed
            .iter()
            .map(|m| (&text[m.range.clone()], m.name.as_str(), m.kind.clone()))
            .collect();
        assert_eq!(
            extracted,
            vec![
                ("@project:duwest", "duwest", RoomInlineMentionKind::Project),
                (
                    "@file:src/main.rs",
                    "src/main.rs",
                    RoomInlineMentionKind::File
                ),
                ("@team:Core", "Core", RoomInlineMentionKind::Team),
                (
                    "@Coordinator",
                    "Coordinator",
                    RoomInlineMentionKind::Coordinator {
                        character: TeamCharacter::Hexagon
                    }
                ),
                (
                    &format!("@{bot_name}") as &str,
                    bot_name.as_str(),
                    RoomInlineMentionKind::Bot {
                        bot_id: Some(bot_id),
                        character: bot_char
                    }
                ),
                (
                    "@Monitor",
                    "Monitor",
                    RoomInlineMentionKind::Monitor {
                        character: TeamCharacter::Diamond
                    }
                ),
                (
                    "@parser-worker",
                    "parser-worker",
                    RoomInlineMentionKind::Worker {
                        worker_id: Some("w1".into()),
                        character: TeamCharacter::Square
                    }
                ),
            ]
        );
    }
}
