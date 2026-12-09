//! A Conference room line that replies to another (decision 0122): the quoted line it keeps, as the room shows it and
//! as a task made from the reply keeps it for context.

use std::collections::HashMap;

use massorca_core_store::{BotRow, Store, TeamRoomMessageRow, TeamRow};
use massorca_protocol::methods::team_room::{RoomAuthor, RoomQuote};
use massorca_protocol::{ErrorBody, codes};

use super::store_error;

/// The longest room line a reply's context or prompt reads.
pub(super) const LINE_CHARS: usize = 300;
/// The longest quote a line shows.
pub(super) const QUOTE_CHARS: usize = 200;

/// Whether a line is a bot's own line: it names its bot and is not a choice card.
pub(super) fn is_bot_line(line: &TeamRoomMessageRow) -> bool {
    line.author == "bot" && line.bot_id.is_some() && line.card.is_none()
}

/// The line `id` of `team`'s room, which a person's line replies to.
pub(super) fn quoted_line(
    store: &Store,
    team: &TeamRow,
    id: &str,
) -> Result<TeamRoomMessageRow, ErrorBody> {
    store
        .get_team_room_message(id)
        .map_err(store_error)?
        .filter(|line| line.team_id == team.id)
        .ok_or_else(|| {
            ErrorBody::new(
                codes::TEAM_ROOM_LINE_NOT_FOUND,
                format!("no line {id} in the room of team {}", team.name),
            )
        })
}

/// The bot of the team whose line `quoted` is, when it is a bot's line.
pub(super) fn replied_bot<'a>(
    bots: &'a [BotRow],
    quoted: Option<&TeamRoomMessageRow>,
) -> Option<&'a BotRow> {
    let id = quoted.filter(|line| is_bot_line(line))?.bot_id.as_deref()?;
    bots.iter().find(|bot| bot.id == id)
}

/// What a task made from a reply keeps of the line it quotes.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn context(quoted: &TeamRoomMessageRow, bots: &[BotRow]) -> String {
    context_with_senders(quoted, bots, &HashMap::new())
}

/// What a task made from a reply keeps of the line it quotes, resolving Swarm sender names too.
pub(super) fn context_with_senders(
    quoted: &TeamRoomMessageRow,
    bots: &[BotRow],
    swarm_senders: &HashMap<String, String>,
) -> String {
    format!(
        "In reply to {}: {}",
        speaker_with_senders(quoted, bots, swarm_senders),
        excerpt(&quoted.text, QUOTE_CHARS)
    )
}

/// The quote a line shows of the line it replies to, resolving Swarm sender names (Coordinator, Monitor, workers).
pub(super) fn quote_with_senders(
    quoted: &TeamRoomMessageRow,
    bots: &[BotRow],
    swarm_senders: &HashMap<String, String>,
) -> RoomQuote {
    let bot_name = quoted
        .bot_id
        .as_deref()
        .and_then(|id| bots.iter().find(|bot| bot.id == id))
        .map(|bot| bot.name.clone())
        .or_else(|| {
            (quoted.author == "bot" && quoted.card.is_none())
                .then(|| swarm_senders.get(&quoted.id).cloned())
                .flatten()
        });
    RoomQuote {
        id: quoted.id.clone(),
        author: match quoted.author.as_str() {
            "person" => RoomAuthor::Person,
            "bot" => RoomAuthor::Bot,
            _ => RoomAuthor::Unknown,
        },
        bot_name,
        text: excerpt(&quoted.text, QUOTE_CHARS),
    }
}

/// Who wrote a line, as a reply's prompt and context name them.
pub(super) fn speaker(line: &TeamRoomMessageRow, bots: &[BotRow]) -> String {
    speaker_with_senders(line, bots, &HashMap::new())
}

/// Who wrote a line, resolving Swarm sender names (Coordinator, Monitor, ephemeral workers) when `bot_id` is absent.
pub(super) fn speaker_with_senders(
    line: &TeamRoomMessageRow,
    bots: &[BotRow],
    swarm_senders: &HashMap<String, String>,
) -> String {
    if line.author == "person" {
        return "Person".to_owned();
    }
    if line.card.is_some() {
        return "Conference room".to_owned();
    }
    line.bot_id
        .as_deref()
        .and_then(|id| bots.iter().find(|bot| bot.id == id))
        .map(|bot| bot.name.clone())
        .or_else(|| swarm_senders.get(&line.id).cloned())
        .unwrap_or_else(|| "A removed bot".to_owned())
}

/// `text` on one line, cut to `max` characters, stripping nested reply/session-reference boilerplate so parent
/// bodies are never duplicated across turns.
pub(super) fn excerpt(text: &str, max: usize) -> String {
    let primary = strip_reference_tail(text);
    cut(
        &primary.split_whitespace().collect::<Vec<_>>().join(" "),
        max,
    )
}

fn strip_reference_tail(text: &str) -> &str {
    let mut end = text.len();
    for marker in [
        "\n\nFull output: session ",
        "\n\nSalida completa: sesión ",
        "\n\nIn reply to ",
        "\n\nAssigned: ",
        "\n\nAsignado: ",
    ] {
        if let Some(idx) = text.find(marker)
            && idx > 0
            && idx < end
        {
            end = idx;
        }
    }
    &text[..end]
}

/// `text` cut to `max` characters, the last of them "…".
pub(super) fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max - 1).collect();
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use massorca_core_store::TeamRoomMessageRow;

    use super::*;

    fn msg(id: &str, author: &str, bot_id: Option<&str>, text: &str) -> TeamRoomMessageRow {
        TeamRoomMessageRow {
            id: id.to_owned(),
            team_id: "t1".to_owned(),
            author: author.to_owned(),
            bot_id: bot_id.map(str::to_owned),
            text: text.to_owned(),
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
            channel: "conference".to_owned(),
            truncated: false,
            session_id: None,
            created_at: 1,
        }
    }

    #[test]
    fn quote_resolves_swarm_sender_and_bounds_nested_parent_text() {
        let coord_msg = msg(
            "m-coord",
            "bot",
            None,
            &format!(
                "Summary line one.\n\n{}\n\nIn reply to Person: old parent body that must not repeat\n\nFull output: session `s-1` · task `t-1`",
                "word ".repeat(80)
            ),
        );
        let senders = HashMap::from([("m-coord".to_owned(), "Coordinator".to_owned())]);
        let quoted = quote_with_senders(&coord_msg, &[], &senders);
        assert_eq!(quoted.id, "m-coord");
        assert_eq!(quoted.bot_name.as_deref(), Some("Coordinator"));
        assert!(quoted.text.chars().count() <= QUOTE_CHARS);
        assert!(!quoted.text.contains("old parent body"));
        assert!(!quoted.text.contains("Full output: session"));

        let ctx = context_with_senders(&coord_msg, &[], &senders);
        assert!(ctx.starts_with("In reply to Coordinator: Summary line one."));
        assert!(!ctx.contains("A removed bot"));
    }
}
