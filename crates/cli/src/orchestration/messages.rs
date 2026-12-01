//! `massorca orchestration send|check|reply|inbox` (CLI-13, decision 0194): the messages of a Run. An agent's messages are
//! sent as its own session and read as its own; the owner acts as the coordinator. A host without
//! `orchestration-messages/1` is refused before anything is sent (CLI-03).

use clap::{Args, ValueEnum};
use massorca_client::Client;
use massorca_protocol::codes;
use massorca_protocol::methods::orchestration::{
    MessageCheck, MessageCheckParams, MessageInbox, MessageInboxParams, MessageReplyParams,
    MessageSendParams, MessageSent, OrchestrationMessage, OrchestrationMessageKind,
    OrchestrationPriority,
};
use serde_json::Value;

use super::{RequestArgs, RunArg, call_error, calling_terminal, mutation_error, request_id};
use crate::error::{CliError, exit};
use crate::output::Output;
use crate::target::Target;

/// The types a message can have (AUTO-18). `dispatch` and `worker_done` are refused until dispatch settlement exists.
#[derive(Debug, Clone, Copy, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum MessageTypeArg {
    Status,
    Dispatch,
    WorkerDone,
    MergeReady,
    Escalation,
    Handoff,
    DecisionGate,
    Question,
    Heartbeat,
}

impl From<MessageTypeArg> for OrchestrationMessageKind {
    fn from(kind: MessageTypeArg) -> Self {
        match kind {
            MessageTypeArg::Status => Self::Status,
            MessageTypeArg::Dispatch => Self::Dispatch,
            MessageTypeArg::WorkerDone => Self::WorkerDone,
            MessageTypeArg::MergeReady => Self::MergeReady,
            MessageTypeArg::Escalation => Self::Escalation,
            MessageTypeArg::Handoff => Self::Handoff,
            MessageTypeArg::DecisionGate => Self::DecisionGate,
            MessageTypeArg::Question => Self::Question,
            MessageTypeArg::Heartbeat => Self::Heartbeat,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum PriorityArg {
    Normal,
    High,
    Urgent,
}

impl From<PriorityArg> for OrchestrationPriority {
    fn from(priority: PriorityArg) -> Self {
        match priority {
            PriorityArg::Normal => Self::Normal,
            PriorityArg::High => Self::High,
            PriorityArg::Urgent => Self::Urgent,
        }
    }
}

#[derive(Debug, Args)]
pub struct SendArgs {
    /// `coordinator`, or a task id of the Run.
    #[arg(long, value_name = "TO")]
    pub to: String,
    /// What the message is.
    #[arg(long = "type", value_name = "TYPE", value_enum, default_value_t = MessageTypeArg::Status)]
    pub kind: MessageTypeArg,
    /// One line naming the message.
    #[arg(long, value_name = "TEXT")]
    pub subject: String,
    /// The message text.
    #[arg(long, value_name = "TEXT")]
    pub body: String,
    #[arg(long, value_enum, default_value_t = PriorityArg::Normal)]
    pub priority: PriorityArg,
    /// The thread the message joins; a new thread when absent.
    #[arg(long, value_name = "THREAD")]
    pub thread: Option<String>,
    /// A JSON value sent with the message.
    #[arg(long, value_name = "JSON")]
    pub payload: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    #[command(flatten)]
    pub run: RunArg,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct ReplyArgs {
    /// The id of the message being answered.
    pub message: String,
    #[arg(long, value_name = "TEXT")]
    pub body: String,
    #[arg(long = "type", value_name = "TYPE", value_enum)]
    pub kind: Option<MessageTypeArg>,
    #[arg(long, value_enum, default_value_t = PriorityArg::Normal)]
    pub priority: PriorityArg,
    /// Defaults to `Re:` and the answered subject.
    #[arg(long, value_name = "TEXT")]
    pub subject: Option<String>,
    #[arg(long, value_name = "JSON")]
    pub payload: Option<String>,
    #[command(flatten)]
    pub request: RequestArgs,
}

#[derive(Debug, Args)]
pub struct InboxArgs {
    /// Shows the messages of one recipient: `coordinator`, or a task id of the Run.
    #[arg(long, value_name = "TO")]
    pub to: Option<String>,
    #[command(flatten)]
    pub run: RunArg,
}

pub async fn send(
    client: &Client,
    target: &Target,
    args: SendArgs,
    output: Output,
) -> Result<(), CliError> {
    let request = request_id(args.request);
    let params = MessageSendParams {
        run: args.run.run,
        terminal: calling_terminal(target),
        to: args.to,
        kind: args.kind.into(),
        subject: args.subject,
        body: args.body,
        priority: args.priority.into(),
        thread: args.thread,
        payload: payload_arg(args.payload)?,
        from: None,
        request_id: Some(request.clone()),
    };
    let sent = client
        .orchestration_message_send(&params)
        .await
        .map_err(|error| mutation_error(error, &request))?;
    output.success(&sent, &sent_lines(&sent, "sent"));
    Ok(())
}

pub async fn check(
    client: &Client,
    target: &Target,
    args: CheckArgs,
    output: Output,
) -> Result<(), CliError> {
    let request = request_id(args.request);
    let params = MessageCheckParams {
        run: args.run.run,
        terminal: calling_terminal(target),
        request_id: Some(request.clone()),
    };
    let checked = client
        .orchestration_message_check(&params)
        .await
        .map_err(|error| mutation_error(error, &request))?;
    output.success(&checked, &check_lines(&checked));
    Ok(())
}

pub async fn reply(client: &Client, args: ReplyArgs, output: Output) -> Result<(), CliError> {
    let request = request_id(args.request);
    let params = MessageReplyParams {
        message: args.message,
        body: args.body,
        kind: args.kind.map(OrchestrationMessageKind::from),
        priority: args.priority.into(),
        subject: args.subject,
        payload: payload_arg(args.payload)?,
        from: None,
        request_id: Some(request.clone()),
    };
    let sent = client
        .orchestration_message_reply(&params)
        .await
        .map_err(|error| mutation_error(error, &request))?;
    output.success(&sent, &sent_lines(&sent, "replied"));
    Ok(())
}

pub async fn inbox(
    client: &Client,
    target: &Target,
    args: InboxArgs,
    output: Output,
) -> Result<(), CliError> {
    let params = MessageInboxParams {
        run: args.run.run,
        terminal: calling_terminal(target),
        to: args.to,
    };
    let inbox = client
        .orchestration_message_inbox(&params)
        .await
        .map_err(call_error)?;
    output.success(&inbox, &inbox_lines(&inbox));
    Ok(())
}

/// `--payload` as JSON; text that is not JSON is refused before anything is sent.
fn payload_arg(payload: Option<String>) -> Result<Option<Value>, CliError> {
    payload
        .map(|text| {
            serde_json::from_str(&text).map_err(|error| {
                CliError::new(
                    codes::REQUEST_INVALID_PARAMS,
                    format!("--payload must be JSON: {error}"),
                    exit::ERROR,
                )
            })
        })
        .transpose()
}

/// `<id>\t<from> -> <to>\t<type>\t<priority>\t<subject>`, marked unread when it is.
fn message_line(message: &OrchestrationMessage) -> String {
    let unread = if message.read { "" } else { "\t(unread)" };
    format!(
        "{}\t{} -> {}\t{}\t{}\t{}{unread}",
        message.id,
        message.from,
        message.to,
        message.kind.as_str(),
        message.priority.as_str(),
        message.subject
    )
}

/// `sent message <id> to <to>`, or the note of a repeated request id or a message a reset removed.
fn sent_lines(sent: &MessageSent, verb: &str) -> Vec<String> {
    let first = match &sent.message {
        Some(message) => format!("{verb} message {} to {}", message.id, message.to),
        None => {
            "the request had taken effect, but a reset has removed its message since".to_owned()
        }
    };
    let mut lines = vec![first];
    if sent.repeated {
        lines.push(format!(
            "request {} had taken effect already; nothing changed now",
            sent.request_id
        ));
    }
    lines
}

fn check_lines(checked: &MessageCheck) -> Vec<String> {
    if checked.messages.is_empty() {
        return vec!["no unread messages".to_owned()];
    }
    checked.messages.iter().map(message_line).collect()
}

fn inbox_lines(inbox: &MessageInbox) -> Vec<String> {
    if inbox.messages.is_empty() {
        return vec!["no messages".to_owned()];
    }
    inbox.messages.iter().map(message_line).collect()
}
