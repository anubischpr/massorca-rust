//! `massorca history list`, `show`, and `import`: the Claude Code, Codex, and Antigravity conversations this host
//! kept, read from their session logs (decisions 0157, 0246). Read-only; the service on the host reads the logs and
//! `--host` reads a paired host.

use clap::Args;
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::history::{
    Conversation, HistoryImportParams, HistoryImportResult, HistoryList, HistoryListParams,
    HistoryShow, HistoryShowParams, Role,
};

use crate::connect::connect;
use crate::error::CliError;
use crate::output::Output;
use crate::target::Target;
use crate::time_text::utc_minute;
use crate::workspace_text;

/// Options of `massorca history list`.
#[derive(Debug, Args)]
pub struct HistoryListArgs {
    /// Only conversations of this agent kind: `claude`, `codex`, or `antigravity`.
    #[arg(long, value_name = "KIND")]
    pub agent: Option<String>,
}

/// Options of `massorca history show`.
#[derive(Debug, Args)]
pub struct HistoryShowArgs {
    /// The conversation's id, as `massorca history list` prints it.
    pub id: String,
    /// The index of the first message to show. Defaults to 0.
    #[arg(long, value_name = "N")]
    pub offset: Option<u64>,
    /// How many messages to show, at most 200. Defaults to 50.
    #[arg(long, value_name = "N")]
    pub limit: Option<u32>,
}

/// Options of `massorca history import`.
#[derive(Debug, Args)]
pub struct HistoryImportArgs {
    /// The conversation's id, as `massorca history list` prints it.
    pub id: String,
    /// Target workspace (id, name or path).
    #[arg(long, short = 'w', value_name = "WORKSPACE")]
    pub workspace: String,
    /// Optional title for the imported session.
    #[arg(long, value_name = "TITLE")]
    pub title: Option<String>,
}

/// Runs `history list` against the service `target` names.
pub async fn list(
    target: &Target,
    autostart: bool,
    args: HistoryListArgs,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let list = client
        .history_list(&HistoryListParams { kind: args.agent })
        .await?;
    output.success(&list, &list_lines(&list));
    Ok(())
}

/// Runs `history show` against the service `target` names.
pub async fn show(
    target: &Target,
    autostart: bool,
    args: HistoryShowArgs,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let shown = client
        .history_show(&HistoryShowParams {
            id: args.id,
            offset: args.offset,
            limit: args.limit,
        })
        .await?;
    output.success(&shown, &show_lines(&shown));
    Ok(())
}

/// Runs `history import` against the service `target` names.
pub async fn import(
    target: &Target,
    autostart: bool,
    args: HistoryImportArgs,
    output: Output,
) -> Result<(), CliError> {
    let client = connect(target, autostart).await?;
    let imported = client
        .history_import(&HistoryImportParams {
            id: args.id,
            workspace: args.workspace,
            title: args.title,
        })
        .await?;
    output.success(&imported, &import_lines(&imported));
    Ok(())
}

/// Summary lines for `massorca history import`.
pub fn import_lines(imported: &HistoryImportResult) -> Vec<String> {
    let mut lines = if imported.already_imported {
        vec![format!(
            "already imported as {} ({}) in workspace {}",
            imported.session.id, imported.session.kind, imported.session.workspace_id
        )]
    } else if imported.session.run == RunType::Terminal {
        vec![format!(
            "imported {} ({}, reference) into workspace {}",
            imported.session.id, imported.session.kind, imported.session.workspace_id
        )]
    } else {
        vec![format!(
            "imported {} ({}, {} messages) into workspace {}",
            imported.session.id,
            imported.session.kind,
            imported.imported_messages,
            imported.session.workspace_id
        )]
    };
    if let Some(agent_ref) = &imported.session.agent_ref {
        lines.push(format!("agent ref: {agent_ref}"));
    }
    if !imported.complete {
        lines.push(
            "the log is larger than one read covers; only the read prefix was imported".to_owned(),
        );
    }
    lines
}

/// One row per conversation, newest first; a line when there are none.
pub fn list_lines(list: &HistoryList) -> Vec<String> {
    if list.conversations.is_empty() {
        return vec!["no Claude Code, Codex, or Antigravity conversations on this host".to_owned()];
    }
    let rows = list.conversations.iter().map(row).collect();
    let mut lines = workspace_text::table(&["ID", "AGENT", "UPDATED", "MESSAGES", "TITLE"], rows);
    if list.truncated {
        lines
            .push("older conversations were left out by a bound; the newest are listed".to_owned());
    }
    lines
}

fn row(conversation: &Conversation) -> Vec<String> {
    vec![
        conversation.id.clone(),
        conversation.kind.clone(),
        conversation
            .updated_at_ms
            .map_or_else(|| "-".to_owned(), utc_minute),
        conversation.message_count.to_string(),
        conversation.title.clone().unwrap_or_else(|| "-".to_owned()),
    ]
}

/// The title and count, then each message: its author and time, and its text; then where the next page starts.
pub fn show_lines(shown: &HistoryShow) -> Vec<String> {
    let title = shown
        .conversation
        .title
        .clone()
        .unwrap_or_else(|| "untitled".to_owned());
    let mut lines = vec![format!(
        "{title} ({}, {} messages)",
        shown.conversation.id, shown.total_messages
    )];
    for message in &shown.messages {
        lines.push(String::new());
        let when = message.at_ms.map_or_else(String::new, utc_minute);
        lines.push(
            format!("{} {when}", role_text(message.role))
                .trim_end()
                .to_owned(),
        );
        lines.extend(message.text.lines().map(str::to_owned));
        if message.truncated {
            lines.push("[text cut]".to_owned());
        }
    }
    if let Some(next) = shown.next_offset {
        lines.push(String::new());
        lines.push(format!(
            "more messages: massorca history show {} --offset {next}",
            shown.conversation.id
        ));
    }
    if !shown.complete {
        lines.push("the log is larger than one read covers; the count is a lower bound".to_owned());
    }
    lines
}

fn role_text(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Unknown => "other",
    }
}

#[cfg(test)]
mod tests {
    use massorca_protocol::methods::history::{
        Conversation, HistoryList, HistoryShow, Message, Role,
    };

    use super::{list_lines, show_lines};

    fn conversation(title: Option<&str>) -> Conversation {
        Conversation {
            id: "claude/default/s1".to_owned(),
            kind: "claude".to_owned(),
            home: "default".to_owned(),
            title: title.map(str::to_owned),
            project: None,
            started_at_ms: None,
            updated_at_ms: Some(1_767_616_200_000),
            message_count: 2,
        }
    }

    #[test]
    fn an_empty_list_says_so_and_a_list_has_one_row_per_conversation() {
        let empty = HistoryList {
            conversations: Vec::new(),
            truncated: false,
        };
        assert_eq!(
            list_lines(&empty),
            ["no Claude Code, Codex, or Antigravity conversations on this host"]
        );
        let listed = HistoryList {
            conversations: vec![conversation(Some("Add a login page"))],
            truncated: true,
        };
        let lines = list_lines(&listed);
        assert!(lines[0].starts_with("ID"), "{lines:?}");
        assert!(lines.iter().any(|line| line.contains("Add a login page")));
        assert!(lines.last().unwrap().contains("left out by a bound"));
    }

    #[test]
    fn a_page_shows_each_message_and_where_the_next_one_starts() {
        let shown = HistoryShow {
            conversation: conversation(None),
            messages: vec![Message {
                role: Role::User,
                text: "first\nsecond".to_owned(),
                at_ms: None,
                truncated: false,
            }],
            total_messages: 5,
            next_offset: Some(1),
            complete: true,
        };
        let lines = show_lines(&shown);
        assert_eq!(lines[0], "untitled (claude/default/s1, 5 messages)");
        assert_eq!(lines[2], "user");
        assert_eq!(lines[3], "first");
        assert_eq!(lines[4], "second");
        assert_eq!(
            lines.last().unwrap(),
            "more messages: massorca history show claude/default/s1 --offset 1"
        );
    }
}
