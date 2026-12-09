//! The Conference room as the page draws it (bt-conference-room, screens 4.2, decision 0102): the lines of the team's
//! room with who wrote them and the task, routine or choice card each is about, and the bot that receives a line naming
//! no bot.

use jiff::Timestamp;
use jiff::tz::TimeZone;
use massorca_protocol::methods::tasks::Column as WireColumn;
use massorca_protocol::methods::team_room::{
    RoomAuthor, RoomCard, RoomChannel, RoomQuote, TeamRoomMessage, WorkerOutcome,
};
use massorca_protocol::methods::teams::{
    DelegationLink, Routine, RoutineCadence, SwarmSenderKind, SystemRoleKind, TeamCharacter,
};

use super::types::{BotId, Team, swarm_to_team_character};
use crate::service::{TeamIds, TeamRoomRead};

/// What the room says while it has no line.
pub const EMPTY_ROOM: &str = "Ask a bot, or describe what the team should do.";
/// What the room of a team without bots says above its composer.
pub const NO_BOTS: &str = "Add a bot to this team first.";

/// What the room shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoomView {
    /// The room was not read yet.
    Loading,
    /// The room cannot be read: the service's sentence.
    Unavailable(String),
    /// The lines, oldest first; empty draws `EMPTY_ROOM`.
    Lines(Vec<RoomLine>),
}

/// One line of the room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomLine {
    pub id: String,
    pub speaker: Speaker,
    pub text: String,
    /// The local clock time it was posted, "10:42".
    pub time: String,
    pub task: Option<RoomTask>,
    /// The one-time routine the line scheduled (decision 0121).
    pub routine: Option<RoomRoutine>,
    /// The choice card the line is (decision 0121).
    pub card: Option<RoomCard>,
    /// The id of the line this message replies to, if any (decision 0122).
    pub reply_to: Option<String>,
    /// The display author of the quoted parent line, when present.
    pub quote_author: Option<String>,
    /// The bounded preview text of the quoted parent line, when present.
    pub quote_text: Option<String>,
    /// The line it replies to, "Mara: Parsed the headers" (decision 0122).
    pub quote: Option<String>,
    /// Associated agent session id for on-demand full response and `View session`, when available.
    pub session_id: Option<String>,
    /// Source team display name when a line was forwarded or routed from another team.
    pub source_team_name: Option<String>,
    /// Whether the service truncated the visible summary body (`TeamRoomMessage.truncated`).
    pub truncated: bool,
    /// Whether this line belongs to the internal Swarm Board channel rather than the Conference thread.
    pub is_swarm_board: bool,
}

/// The routine a line scheduled, as its "Routine created" card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomRoutine {
    pub name: String,
    /// "Once on 2026-11-30 at 09:00, Europe/Madrid": the zone it runs on, its own or the host's.
    pub when: String,
}

/// Who wrote a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Speaker {
    Person,
    /// A bot of the team; `lead` draws the Lead chip.
    Bot {
        bot_id: Option<BotId>,
        name: String,
        lead: bool,
        character: TeamCharacter,
    },
    /// A Swarm system role (`Coordinator`, `Monitor`) or ephemeral dynamic worker.
    Swarm {
        kind: SwarmSenderKind,
        sender_id: Option<String>,
        name: String,
        character: TeamCharacter,
    },
    /// The room itself, which asks on a choice card who takes a request.
    Room,
    /// A bot that was removed since, or an author this build does not know.
    Gone,
}

/// The task a line is about, as its card shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomTask {
    pub id: String,
    pub title: String,
    pub column: &'static str,
    pub session_id: Option<String>,
    /// The children the task delegated, oldest first (decision 0128).
    pub children: Vec<RoomChild>,
}

/// A child a task delegated, as its card lists it under the task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomChild {
    pub title: String,
    pub column: &'static str,
    /// The child only read in its parent's workspace.
    pub read_only: bool,
    /// The subject of the child's latest status message to its parent (decision 0129).
    pub status: Option<String>,
    /// The outcome its `worker_done` reported: `succeeded` or `failed`.
    pub reported: Option<&'static str>,
}

impl RoomChild {
    /// The row a task card lists the child as: title, state, workspace, report and latest status (X-DL-01).
    pub fn row_text(&self) -> String {
        let mut text = format!("{} · {}", self.title, self.column);
        if self.read_only {
            text.push_str(" · reads in the parent's workspace");
        }
        if let Some(reported) = self.reported {
            text.push_str(" · reported ");
            text.push_str(reported);
        }
        if let Some(status) = &self.status {
            text.push_str(" · ");
            text.push_str(status);
        }
        text
    }
}

/// The room of `team` from the store's read of it.
pub fn room_view(
    read: Option<&TeamRoomRead>,
    team: &Team,
    ids: &TeamIds,
    zone: &TimeZone,
) -> RoomView {
    let links = read.map_or(&[][..], |read| read.delegations.as_slice());
    match read.map(|read| &read.room) {
        None => RoomView::Loading,
        Some(Err(refusal)) => RoomView::Unavailable(refusal.sentence()),
        Some(Ok(messages)) => RoomView::Lines(
            messages
                .iter()
                .map(|message| room_line(message, team, ids, zone, links))
                .collect(),
        ),
    }
}

fn room_line(
    message: &TeamRoomMessage,
    team: &Team,
    ids: &TeamIds,
    zone: &TimeZone,
    links: &[DelegationLink],
) -> RoomLine {
    let speaker = match message.author {
        RoomAuthor::Person => Speaker::Person,
        RoomAuthor::Bot if message.card.is_some() => Speaker::Room,
        RoomAuthor::Bot => match (&message.bot_name, message.bot_id.as_deref()) {
            (Some(name), Some(id)) => {
                let bot_id = ids.get(id).map(BotId);
                let character = bot_id
                    .and_then(|bot_id| team.bot(bot_id))
                    .map_or(team.character, |bot| bot.character);
                Speaker::Bot {
                    bot_id,
                    name: name.clone(),
                    lead: team.lead.is_some() && bot_id == team.lead,
                    character,
                }
            }
            _ => swarm_speaker(message, team).unwrap_or(Speaker::Gone),
        },
        RoomAuthor::Unknown => Speaker::Gone,
    };
    let session_id = resolve_line_session_id(message, &speaker, team);
    let reply_to = message
        .reply_to
        .clone()
        .or_else(|| message.quoted.as_ref().map(|quote| quote.id.clone()));
    let quote_author = message
        .quoted
        .as_ref()
        .map(|quote| quote_speaker(quote).to_owned());
    let quote_text_body = message.quoted.as_ref().map(|quote| quote.text.clone());
    RoomLine {
        id: message.id.clone(),
        speaker,
        text: message.text.clone(),
        time: clock_text(message.created_at_ms, zone),
        task: message.task.as_ref().map(|task| RoomTask {
            id: task.id.clone(),
            title: task.title.clone(),
            column: column_word(task.column),
            session_id: task.session_id.clone(),
            children: children_of(&task.id, links),
        }),
        routine: message.routine.as_ref().map(|routine| RoomRoutine {
            name: routine.name.clone(),
            when: routine_when(routine),
        }),
        card: message.card.clone(),
        reply_to,
        quote_author,
        quote_text: quote_text_body,
        quote: message.quoted.as_ref().map(quote_text),
        session_id,
        source_team_name: message.source_team_name.clone(),
        truncated: message.truncated,
        is_swarm_board: message.channel == RoomChannel::SwarmBoard,
    }
}

/// Resolves Swarm sender attribution (`Coordinator`, `Monitor`, or ephemeral worker) for a room line.
fn swarm_speaker(message: &TeamRoomMessage, team: &Team) -> Option<Speaker> {
    if let Some(sender) = team.swarm.as_ref().and_then(|swarm| {
        swarm
            .room_senders
            .iter()
            .find(|s| s.message_id == message.id)
    }) {
        // Keep Coordinator/Team character consistent with Team == Coordinator when the system role is present.
        let character = match sender.kind {
            SwarmSenderKind::Coordinator => team
                .system_role(SystemRoleKind::Coordinator)
                .map(|r| swarm_to_team_character(r.character))
                .filter(|c| *c != TeamCharacter::Unknown)
                .unwrap_or_else(|| {
                    let from_sender = swarm_to_team_character(sender.character);
                    if from_sender == TeamCharacter::Unknown {
                        team.character
                    } else {
                        from_sender
                    }
                }),
            SwarmSenderKind::Monitor => team
                .system_role(SystemRoleKind::Monitor)
                .map(|r| swarm_to_team_character(r.character))
                .filter(|c| *c != TeamCharacter::Unknown)
                .unwrap_or_else(|| swarm_to_team_character(sender.character)),
            _ => swarm_to_team_character(sender.character),
        };
        return Some(Speaker::Swarm {
            kind: sender.kind,
            sender_id: sender.sender_id.clone(),
            name: sender.name.clone(),
            character,
        });
    }
    let name = message.bot_name.as_deref()?;
    if name.eq_ignore_ascii_case("coordinator") {
        let role = team.system_role(SystemRoleKind::Coordinator);
        return Some(Speaker::Swarm {
            kind: SwarmSenderKind::Coordinator,
            sender_id: role.map(|r| r.id.clone()),
            name: "Coordinator".to_owned(),
            character: effective_team_character(team),
        });
    }
    if name.eq_ignore_ascii_case("monitor") {
        let role = team.system_role(SystemRoleKind::Monitor);
        return Some(Speaker::Swarm {
            kind: SwarmSenderKind::Monitor,
            sender_id: role.map(|r| r.id.clone()),
            name: "Monitor".to_owned(),
            character: role
                .map(|r| swarm_to_team_character(r.character))
                .filter(|c| *c != TeamCharacter::Unknown)
                .unwrap_or(TeamCharacter::Diamond),
        });
    }
    None
}

/// Effective character for `team`, governed by its Coordinator system role when present.
fn effective_team_character(team: &Team) -> TeamCharacter {
    team.system_role(SystemRoleKind::Coordinator)
        .map(|role| swarm_to_team_character(role.character))
        .filter(|character| *character != TeamCharacter::Unknown)
        .unwrap_or(team.character)
}

/// Resolves the author label for a quoted room line.
fn quote_speaker(quote: &RoomQuote) -> &str {
    match (quote.author, quote.bot_name.as_deref()) {
        (RoomAuthor::Person, _) => "You",
        (RoomAuthor::Bot, Some(name)) => name,
        _ => "A removed bot",
    }
}

/// A quoted line as a reply shows it: who wrote it, then its text.
fn quote_text(quote: &RoomQuote) -> String {
    format!("{}: {}", quote_speaker(quote), quote.text)
}

/// Resolves an associated agent session ID from the message's task, Swarm worker/Coordinator
/// metadata, or an explicit `session:<id>` / `session_id:<id>` reference token on bot lines.
fn resolve_line_session_id(
    message: &TeamRoomMessage,
    speaker: &Speaker,
    team: &Team,
) -> Option<String> {
    if let Some(sid) = message
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(sid.to_owned());
    }
    if let Some(sid) = message
        .task
        .as_ref()
        .and_then(|task| task.session_id.as_ref())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return Some(sid.to_owned());
    }
    if let Speaker::Swarm {
        kind,
        sender_id,
        name,
        ..
    } = speaker
        && let Some(swarm) = &team.swarm
    {
        match kind {
            SwarmSenderKind::Worker => {
                let worker = swarm
                    .active_workers
                    .iter()
                    .chain(swarm.missions.iter().flat_map(|m| m.workers.iter()))
                    .find(|w| {
                        sender_id.as_deref().is_some_and(|sid| w.id == sid)
                            || w.name.eq_ignore_ascii_case(name)
                    });
                if let Some(sid) = worker
                    .and_then(|w| w.session_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(sid.to_owned());
                }
            }
            SwarmSenderKind::Coordinator => {
                if let Some(sid) = swarm
                    .missions
                    .iter()
                    .find(|m| m.room_message_id.as_deref() == Some(message.id.as_str()))
                    .and_then(|m| m.coordinator_session_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(sid.to_owned());
                }
            }
            SwarmSenderKind::Monitor | SwarmSenderKind::Unknown => {}
        }
    }
    if !matches!(speaker, Speaker::Person) {
        return extract_session_ref(&message.text);
    }
    None
}

/// Extracts an explicit structured session reference like `session:<id>`, `[session: <id>]`,
/// or `session_id:<id>` when present in a bot message summary.
fn extract_session_ref(text: &str) -> Option<String> {
    for prefix in [
        "session_id:",
        "session_id=",
        "session_id `",
        "session:",
        "session: ",
        "session `",
    ] {
        let mut cursor = 0usize;
        while let Some(rel) = text[cursor..].find(prefix) {
            let start = cursor + rel;
            let boundary_ok = start == 0
                || text[..start]
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_alphanumeric() && c != '_');
            let value_start = start + prefix.len();
            if boundary_ok {
                let rest = &text[value_start..];
                let token_end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
                    .unwrap_or(rest.len());
                let candidate = &rest[..token_end];
                if candidate.len() >= 2
                    && (candidate.chars().any(|c| c.is_ascii_digit())
                        || candidate.contains('-')
                        || candidate.contains('_'))
                {
                    return Some(candidate.to_owned());
                }
            }
            cursor = value_start;
        }
    }
    None
}

/// When a routine runs, in words, with its zone; the room schedules only one-time routines.
fn routine_when(routine: &Routine) -> String {
    let when = match (routine.cadence, routine.run_date.as_deref()) {
        (RoutineCadence::Once, Some(date)) => format!("Once on {date} at {}", routine.time),
        _ => format!("At {}", routine.time),
    };
    match routine.zone.as_deref().or(routine.zone_used.as_deref()) {
        Some(zone) => format!("{when}, {zone}"),
        None => when,
    }
}

/// The column a task card names.
/// The children `parent` delegated, oldest first, as the task card lists them.
fn children_of(parent: &str, links: &[DelegationLink]) -> Vec<RoomChild> {
    links
        .iter()
        .filter(|link| link.parent == parent)
        .map(|link| RoomChild {
            title: link.child.title.clone(),
            column: column_word(link.child.column),
            read_only: link.read_only,
            status: link.report.status.clone(),
            reported: link.report.outcome.and_then(outcome_word),
        })
        .collect()
}

/// The word a child row reports its `worker_done` with; an outcome from a newer peer shows none.
fn outcome_word(outcome: WorkerOutcome) -> Option<&'static str> {
    match outcome {
        WorkerOutcome::Succeeded => Some("succeeded"),
        WorkerOutcome::Failed => Some("failed"),
        WorkerOutcome::Unknown => None,
    }
}

fn column_word(column: WireColumn) -> &'static str {
    match column {
        WireColumn::Open => "To do",
        WireColumn::Running => "Running",
        WireColumn::Waiting => "Waiting for you",
        WireColumn::Done => "Done",
        WireColumn::Unknown => "On the Board",
    }
}

/// "10:42" in `zone`; empty for a time out of range.
pub fn clock_text(at_ms: i64, zone: &TimeZone) -> String {
    Timestamp::from_millisecond(at_ms)
        .map(|at| {
            at.to_zoned_datetime(zone.clone())
                .strftime("%H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// The bot that receives a line naming no bot: the one picked in the composer while it is still on the team, else
/// the lead, else the only bot. `None` with several bots: the room then asks on a choice card.
pub fn receiver(team: &Team, picked: Option<BotId>) -> Option<BotId> {
    picked
        .filter(|bot| team.bot(*bot).is_some())
        .or(team.lead)
        .or(match team.bots.as_slice() {
            [only] => Some(only.id),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::teams::{SampleTeamsSource, TeamsSource};
    use crate::service::Refusal;
    use massorca_protocol::methods::tasks::{CardState, Task, TaskOrigin};
    use massorca_protocol::methods::teams::ChildReport;

    fn team() -> Team {
        SampleTeamsSource.teams().teams()[0].clone()
    }

    fn message(author: RoomAuthor, bot: Option<(&str, &str)>, text: &str) -> TeamRoomMessage {
        TeamRoomMessage {
            id: text.to_owned(),
            author,
            bot_id: bot.map(|(id, _)| id.to_owned()),
            bot_name: bot.map(|(_, name)| name.to_owned()),
            text: text.to_owned(),
            ..crate::service::fixtures::base_team_room_message()
        }
    }

    #[test]
    fn a_reply_shows_who_wrote_the_line_it_quotes() {
        let mut reply = message(RoomAuthor::Person, None, "Why so slow?");
        reply.reply_to = Some("q".to_owned());
        reply.quoted = Some(RoomQuote {
            id: "q".to_owned(),
            author: RoomAuthor::Bot,
            bot_name: Some("Mara".to_owned()),
            text: "Parsed the headers".to_owned(),
        });
        let room = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![reply, message(RoomAuthor::Person, None, "plain")]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&room), &team(), &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(lines[0].quote.as_deref(), Some("Mara: Parsed the headers"));
        assert_eq!(lines[1].quote, None);
    }

    #[test]
    fn a_line_that_scheduled_a_routine_carries_its_card() {
        let routine = Routine {
            id: "r1".to_owned(),
            team_id: "t".to_owned(),
            bot_id: None,
            name: "Back up the docs".to_owned(),
            prompt: "Back up the docs tomorrow at 09:00".to_owned(),
            cadence: RoutineCadence::Once,
            time: "09:00".to_owned(),
            weekday: None,
            month_day: None,
            run_date: Some("2099-01-02".to_owned()),
            zone: None,
            zone_used: Some("Europe/Madrid".to_owned()),
            paused: false,
            starts_as_admin: false,
            next_run_at_ms: Some(1),
            created_at_ms: 1,
        };
        let mut line = message(RoomAuthor::Bot, Some(("b", "Mara")), "Routine created");
        line.routine = Some(routine);
        let room = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![line]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&room), &team(), &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(
            lines[0].routine,
            Some(RoomRoutine {
                name: "Back up the docs".to_owned(),
                when: "Once on 2099-01-02 at 09:00, Europe/Madrid".to_owned(),
            })
        );
        assert_eq!(lines[0].task, None);
    }

    #[test]
    fn an_unread_room_loads_and_a_refused_one_says_why() {
        let team = team();
        let ids = TeamIds::default();
        assert_eq!(
            room_view(None, &team, &ids, &TimeZone::UTC),
            RoomView::Loading
        );
        let refused = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Err(Refusal::unavailable("The service is not connected.")),
        };
        assert!(matches!(
            room_view(Some(&refused), &team, &ids, &TimeZone::UTC),
            RoomView::Unavailable(sentence) if sentence.contains("not connected")
        ));
    }

    #[test]
    fn lines_name_their_speaker_their_time_and_their_task() {
        let team = team();
        let ids = TeamIds::default();
        let mut answer = message(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Added to the Board: Sign-in",
        );
        answer.task = Some(Task {
            id: "task-1".to_owned(),
            team_id: "t".to_owned(),
            project_id: None,
            bot_id: Some("b1".to_owned()),
            title: "Sign-in".to_owned(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column: WireColumn::Running,
            state: CardState::Working,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        });
        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![
                message(RoomAuthor::Person, None, "We need sign-in"),
                answer,
                message(RoomAuthor::Bot, None, "From a removed bot"),
            ]),
        };
        let RoomView::Lines(lines) = room_view(Some(&read), &team, &ids, &TimeZone::UTC) else {
            panic!("the room has lines");
        };
        assert_eq!(lines[0].speaker, Speaker::Person);
        assert_eq!(lines[0].time, "22:13");
        assert_eq!(
            lines[1].speaker,
            Speaker::Bot {
                bot_id: None,
                name: "Mara".to_owned(),
                lead: false,
                character: TeamCharacter::Triangle,
            }
        );
        assert_eq!(
            lines[1].task,
            Some(RoomTask {
                id: "task-1".to_owned(),
                title: "Sign-in".to_owned(),
                column: "Running",
                session_id: None,
                children: Vec::new(),
            })
        );
        assert_eq!(lines[2].speaker, Speaker::Gone);
    }

    #[test]
    fn a_task_card_lists_the_children_it_delegated_and_no_others() {
        let team = team();
        let ids = TeamIds::default();
        let mut answer = message(RoomAuthor::Bot, Some(("b1", "Mara")), "Added to the Board");
        answer.task = Some(wire_task("task-1", "Sign-in", WireColumn::Running));
        let links = vec![
            DelegationLink {
                parent: "task-1".to_owned(),
                read_only: true,
                child: wire_task("task-2", "Review the headers", WireColumn::Open),
                report: ChildReport::default(),
            },
            DelegationLink {
                parent: "task-9".to_owned(),
                read_only: false,
                child: wire_task("task-10", "Elsewhere", WireColumn::Open),
                report: ChildReport::default(),
            },
        ];
        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: links,
            room: Ok(vec![answer]),
        };
        let RoomView::Lines(lines) = room_view(Some(&read), &team, &ids, &TimeZone::UTC) else {
            panic!("the room has lines");
        };
        let task = lines[0].task.as_ref().expect("the line is about a task");
        assert_eq!(
            task.children,
            vec![RoomChild {
                title: "Review the headers".to_owned(),
                column: "To do",
                read_only: true,
                status: None,
                reported: None,
            }]
        );
    }

    #[test]
    fn a_child_row_shows_its_latest_status_and_its_reported_outcome() {
        let links = vec![DelegationLink {
            parent: "task-1".to_owned(),
            read_only: false,
            child: wire_task("task-2", "Write the lexer", WireColumn::Done),
            report: ChildReport {
                status: Some("Numbers parse".to_owned()),
                outcome: Some(WorkerOutcome::Succeeded),
            },
        }];
        let children = children_of("task-1", &links);
        assert_eq!(children[0].status.as_deref(), Some("Numbers parse"));
        assert_eq!(children[0].reported, Some("succeeded"));
        assert_eq!(
            children[0].row_text(),
            "Write the lexer · Done · reported succeeded · Numbers parse"
        );
        let unknown = DelegationLink {
            report: ChildReport {
                status: None,
                outcome: Some(WorkerOutcome::Unknown),
            },
            ..links[0].clone()
        };
        let quiet = children_of("task-1", &[unknown]);
        assert_eq!(quiet[0].row_text(), "Write the lexer · Done");
    }

    fn wire_task(id: &str, title: &str, column: WireColumn) -> Task {
        Task {
            id: id.to_owned(),
            team_id: "t".to_owned(),
            project_id: None,
            bot_id: Some("b1".to_owned()),
            title: title.to_owned(),
            body: String::new(),
            origin: TaskOrigin::Room,
            column,
            state: CardState::Working,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn a_card_line_is_the_room_speaking_and_carries_its_options() {
        use massorca_protocol::methods::team_room::{RoomChoice, RoomChoiceKind};
        let card = RoomCard {
            request_id: "m1".to_owned(),
            options: vec![RoomChoice {
                choice: "todo".to_owned(),
                kind: RoomChoiceKind::Todo,
                label: "Keep in this team's Todo".to_owned(),
            }],
            answer: None,
        };
        let mut line = message(RoomAuthor::Bot, None, "Who should take this?");
        line.card = Some(card.clone());
        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![line]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&read), &team(), &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(lines[0].speaker, Speaker::Room);
        assert_eq!(lines[0].card, Some(card));
    }

    #[test]
    fn a_line_naming_no_bot_goes_to_the_pick_else_the_lead_else_the_only_bot() {
        let mut team = team();
        let first = team.bots[0].id;
        let second = team.bots[1].id;
        team.lead = Some(second);
        assert_eq!(receiver(&team, None), Some(second), "the lead");
        assert_eq!(receiver(&team, Some(first)), Some(first), "the pick");
        assert_eq!(
            receiver(&team, Some(BotId(999))),
            Some(second),
            "a removed pick"
        );
        team.lead = None;
        assert_eq!(receiver(&team, None), None, "several bots: a choice card");
        assert_eq!(receiver(&team, Some(first)), Some(first), "the pick");
        team.bots.truncate(1);
        assert_eq!(receiver(&team, None), Some(first), "the only bot");
        team.bots.clear();
        assert_eq!(receiver(&team, None), None);
    }

    #[test]
    fn swarm_room_senders_resolve_coordinator_monitor_and_ephemeral_workers() {
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, TeamLaneQueue, TeamRoomSwarmSender, TeamSwarmConfig,
            TeamSwarmState,
        };

        let mut team = team();
        team.swarm = Some(TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: Vec::new(),
            monitor_state: MonitorState::Awake,
            missions: Vec::new(),
            active_workers: Vec::new(),
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: vec![
                TeamRoomSwarmSender {
                    message_id: "coord-line".into(),
                    kind: SwarmSenderKind::Coordinator,
                    sender_id: Some("t1:coordinator".into()),
                    name: "Coordinator".into(),
                    character: SwarmCharacter::Square,
                },
                TeamRoomSwarmSender {
                    message_id: "worker-line".into(),
                    kind: SwarmSenderKind::Worker,
                    sender_id: Some("w1".into()),
                    name: "parser-worker".into(),
                    character: SwarmCharacter::Hexagon,
                },
            ],
        });

        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![
                message(RoomAuthor::Bot, None, "coord-line"),
                message(RoomAuthor::Bot, None, "worker-line"),
            ]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&read), &team, &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(
            lines[0].speaker,
            Speaker::Swarm {
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: TeamCharacter::Square,
            }
        );
        assert_eq!(
            lines[1].speaker,
            Speaker::Swarm {
                kind: SwarmSenderKind::Worker,
                sender_id: Some("w1".into()),
                name: "parser-worker".into(),
                character: TeamCharacter::Hexagon,
            }
        );
    }

    #[test]
    fn coordinator_speaker_prefers_live_coordinator_role_character_for_team_consistency() {
        use massorca_protocol::methods::teams::{
            MonitorState, SwarmCharacter, TeamLaneQueue, TeamRoomSwarmSender, TeamSwarmConfig,
            TeamSwarmState, TeamSystemRole,
        };

        let mut team = team();
        team.character = TeamCharacter::Blob;
        team.swarm = Some(TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: vec![TeamSystemRole {
                id: "t1:coordinator".into(),
                team_id: "t1".into(),
                role: SystemRoleKind::Coordinator,
                character: SwarmCharacter::Diamond,
                kind: "claude".into(),
                model: None,
                effort: None,
                enabled: true,
                created_at_ms: 1,
                updated_at_ms: 1,
            }],
            monitor_state: MonitorState::Sleeping,
            missions: Vec::new(),
            active_workers: Vec::new(),
            queue: TeamLaneQueue {
                capacity: 5,
                running_count: 0,
                queued_count: 0,
                running: Vec::new(),
                queued: Vec::new(),
            },
            room_senders: vec![TeamRoomSwarmSender {
                message_id: "coord-line".into(),
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: SwarmCharacter::Square,
            }],
        });

        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![message(RoomAuthor::Bot, None, "coord-line")]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&read), &team, &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(
            lines[0].speaker,
            Speaker::Swarm {
                kind: SwarmSenderKind::Coordinator,
                sender_id: Some("t1:coordinator".into()),
                name: "Coordinator".into(),
                character: TeamCharacter::Diamond,
            }
        );
    }

    #[test]
    fn room_line_resolves_reply_metadata_and_session_ids_from_task_swarm_or_reference() {
        use massorca_protocol::methods::teams::{
            MissionStatus, MonitorState, SwarmCharacter, SwarmWorker, SwarmWorkerStatus,
            TeamLaneQueue, TeamMission, TeamRoomSwarmSender, TeamSwarmConfig, TeamSwarmState,
        };

        let mut team = team();
        team.swarm = Some(TeamSwarmState {
            team_id: "t1".into(),
            config: TeamSwarmConfig {
                team_id: "t1".into(),
                max_concurrent_workers: 5,
                updated_at_ms: 1,
            },
            system_roles: Vec::new(),
            monitor_state: MonitorState::Awake,
            missions: vec![TeamMission {
                id: "m1".into(),
                team_id: "t1".into(),
                room_message_id: Some("coord-msg".into()),
                title: "Audit".into(),
                goal: "Audit room".into(),
                status: MissionStatus::Active,
                coordinator_session_id: Some("sess-coord-1".into()),
                monitor_state: MonitorState::Awake,
                monitor_last_check_at_ms: None,
                tasks: Vec::new(),
                workers: Vec::new(),
                created_at_ms: 1,
                updated_at_ms: 1,
                closed_at_ms: None,
            }],
            active_workers: vec![SwarmWorker {
                id: "w1".into(),
                team_id: "t1".into(),
                mission_id: "m1".into(),
                name: "parser-worker".into(),
                role: "Parser".into(),
                brief: "Parse".into(),
                character: SwarmCharacter::Hexagon,
                kind: "claude".into(),
                model: None,
                effort: None,
                read_only: false,
                status: SwarmWorkerStatus::Completed,
                task_id: None,
                session_id: Some("sess-worker-1".into()),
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
            room_senders: vec![
                TeamRoomSwarmSender {
                    message_id: "coord-msg".into(),
                    kind: SwarmSenderKind::Coordinator,
                    sender_id: Some("t1:coordinator".into()),
                    name: "Coordinator".into(),
                    character: SwarmCharacter::Triangle,
                },
                TeamRoomSwarmSender {
                    message_id: "worker-msg".into(),
                    kind: SwarmSenderKind::Worker,
                    sender_id: Some("w1".into()),
                    name: "parser-worker".into(),
                    character: SwarmCharacter::Hexagon,
                },
            ],
        });

        let mut task_msg = message(RoomAuthor::Bot, Some(("b1", "Mara")), "Done: Sign-in");
        task_msg.id = "task-msg".into();
        let mut t = wire_task("task-1", "Sign-in", WireColumn::Done);
        t.session_id = Some("sess-task-1".into());
        task_msg.task = Some(t);
        task_msg.reply_to = Some("parent-1".into());
        task_msg.quoted = Some(RoomQuote {
            id: "parent-1".into(),
            author: RoomAuthor::Person,
            bot_name: None,
            text: "Please check login".into(),
        });

        let mut coord_msg = message(RoomAuthor::Bot, None, "Mission started");
        coord_msg.id = "coord-msg".into();

        let mut worker_msg = message(RoomAuthor::Bot, None, "Parsed logs");
        worker_msg.id = "worker-msg".into();

        let ref_msg = message(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Completed analysis [session: sess-ref-99]",
        );
        let mut direct_msg = message(
            RoomAuthor::Bot,
            Some(("b1", "Mara")),
            "Detailed summary (session `sess-direct-77`)",
        );
        direct_msg.source_team_name = Some("Marketing".to_owned());

        let mut swarm_board_msg = message(RoomAuthor::Bot, None, "Internal handoff…");
        swarm_board_msg.id = "board-msg-1".into();
        swarm_board_msg.channel = RoomChannel::SwarmBoard;
        swarm_board_msg.truncated = true;
        swarm_board_msg.session_id = Some("sess-coord-full".into());

        let read = TeamRoomRead {
            team: "t".to_owned(),
            number: 1,
            answers_cards: true,
            answers_replies: true,
            typing: Vec::new(),
            delegations: Vec::new(),
            room: Ok(vec![
                task_msg,
                coord_msg,
                worker_msg,
                ref_msg,
                direct_msg,
                swarm_board_msg,
            ]),
        };
        let RoomView::Lines(lines) =
            room_view(Some(&read), &team, &TeamIds::default(), &TimeZone::UTC)
        else {
            panic!("the room has lines");
        };
        assert_eq!(lines[0].reply_to.as_deref(), Some("parent-1"));
        assert_eq!(lines[0].quote_author.as_deref(), Some("You"));
        assert_eq!(lines[0].quote_text.as_deref(), Some("Please check login"));
        assert_eq!(lines[0].session_id.as_deref(), Some("sess-task-1"));
        assert_eq!(
            lines[0].task.as_ref().and_then(|t| t.session_id.as_deref()),
            Some("sess-task-1")
        );
        assert_eq!(lines[1].session_id.as_deref(), Some("sess-coord-1"));
        assert_eq!(lines[2].session_id.as_deref(), Some("sess-worker-1"));
        assert_eq!(lines[3].session_id.as_deref(), Some("sess-ref-99"));
        assert_eq!(lines[4].session_id.as_deref(), Some("sess-direct-77"));
        assert_eq!(lines[0].source_team_name, None);
        assert_eq!(lines[4].source_team_name.as_deref(), Some("Marketing"));
        assert!(!lines[0].truncated);
        assert!(!lines[0].is_swarm_board);
        assert!(lines[5].truncated);
        assert!(lines[5].is_swarm_board);
        assert_eq!(lines[5].session_id.as_deref(), Some("sess-coord-full"));
    }
}
