//! Messages of an orchestration Run (`orchestration.send`, `check`, `reply` and `inbox`, capability
//! `orchestration-messages/1`, CLI-13, decision 0194).
//!
//! Who acts is read from the connection, never from a param. An agent run is its own session: it is the Run's
//! coordinator when its own terminal is bound to the Run, and otherwise a worker that writes as its session. An owner or
//! a paired device acts as the coordinator of the Run it names, or of the Run its terminal is bound to. A run may use
//! only a Run whose every bound terminal lies in its scope (decision 0191); the check runs after the request id is
//! looked up, so a retry answers as the first call did.

use massorca_core_store::{
    COORDINATOR_SENDER, OrchestrationChange, OrchestrationMessageRow, OrchestrationRecipient,
    OrchestrationRequestRow, Store, new_id, now_ms,
};
use massorca_core_terminal::TerminalManager;
use massorca_protocol::methods::orchestration::{
    self, MAX_PAYLOAD_BYTES, MessageAddressKind, MessageCheck, MessageCheckParams, MessageInbox,
    MessageInboxParams, MessageReplyParams, MessageSendParams, MessageSent, OrchestrationMessage,
    OrchestrationMessageKind, OrchestrationPriority,
};
use massorca_protocol::methods::team_room::MAX_MESSAGE_SUBJECT_CHARS;
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde_json::{Value, json};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::message_text::{checked_body, checked_subject};
use crate::features::teams::{blocking, invalid, non_blank, optional_text, store_error};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, require_run_scope};
use crate::registry::RegistrationHandle;

use super::{
    apply, earlier, message_not_found, params_hash, request_id_of, selected_run, stored_run,
};

pub(super) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::ORCHESTRATION_MESSAGES;
    let (read, write) = (Permission::Read, Permission::Workspace);
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(Owner::Core, orchestration::MESSAGE_SEND, cap, write, send)?,
        methods.register(Owner::Core, orchestration::MESSAGE_CHECK, cap, write, check)?,
        methods.register(Owner::Core, orchestration::MESSAGE_REPLY, cap, write, reply)?,
        methods.register(Owner::Core, orchestration::MESSAGE_INBOX, cap, read, inbox)?,
    ])
}

/// Who acts in a message call (decision 0194).
struct Speaker {
    run_id: String,
    /// Whether the caller is the Run's coordinator: an owner or device, or an agent run whose terminal the Run is bound to.
    coordinator: bool,
    /// What the caller writes as: `coordinator`, or its own session.
    sender: String,
    /// Where messages to the caller are addressed: the coordinator, or the caller's own session.
    address: OrchestrationRecipient,
}

fn speaker_of(
    principal: &Principal,
    store: &Store,
    run: Option<String>,
    terminal: Option<String>,
) -> Result<Speaker, ErrorBody> {
    let named = optional_text(run);
    let Some(identity) = principal.run() else {
        let run_id = match named {
            Some(run) => stored_run(store, &run)?.id,
            None => {
                selected_run(
                    store,
                    &orchestration::RunSelector {
                        run: None,
                        terminal,
                    },
                )?
                .id
            }
        };
        return Ok(Speaker {
            run_id,
            coordinator: true,
            sender: COORDINATOR_SENDER.to_owned(),
            address: OrchestrationRecipient::Coordinator,
        });
    };
    let own = own_run_id(store, &identity.session)?;
    let run_id = match (named, &own) {
        (Some(run), _) => stored_run(store, &run)?.id,
        (None, Some(own)) => own.clone(),
        (None, None) => {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_NOT_BOUND,
                format!(
                    "agent run {} has no orchestration Run: its terminal is bound to none, so name one with --run",
                    identity.session
                ),
            ));
        }
    };
    Ok(run_speaker(&identity.session, own.as_deref(), run_id))
}

/// The speaker of an agent run `session` in `run_id`, whose terminal is bound to `own` (decision 0194): the coordinator
/// when that is the same Run, otherwise a worker that writes and is answered as its session.
fn run_speaker(session: &str, own: Option<&str>, run_id: String) -> Speaker {
    if own == Some(run_id.as_str()) {
        return Speaker {
            run_id,
            coordinator: true,
            sender: COORDINATOR_SENDER.to_owned(),
            address: OrchestrationRecipient::Coordinator,
        };
    }
    Speaker {
        run_id,
        coordinator: false,
        sender: session.to_owned(),
        address: OrchestrationRecipient::Session(session.to_owned()),
    }
}

/// The Run the agent run's own terminal is bound to, if any.
fn own_run_id(store: &Store, session: &str) -> Result<Option<String>, ErrorBody> {
    let Some(row) = store.get_agent_session(session).map_err(store_error)? else {
        return Ok(None);
    };
    let Some(terminal) = row.terminal_id else {
        return Ok(None);
    };
    Ok(store
        .orchestration_bound_run(&terminal)
        .map_err(store_error)?
        .map(|run| run.id))
}

/// A run may use only a Run whose every bound terminal lies in its scope (decision 0191). A Run with no terminal, or with
/// a terminal this host no longer knows, is outside every scope: its workspace cannot be checked.
fn require_run_in_scope(
    principal: &Principal,
    place_of: impl Fn(&str) -> Option<(String, Option<String>)>,
    store: &Store,
    method: &str,
    run_id: &str,
) -> Result<(), ErrorBody> {
    let Some(identity) = principal.run() else {
        return Ok(());
    };
    let bound = store
        .orchestration_run_terminals(run_id)
        .map_err(store_error)?;
    let outside = |why: &str| {
        let mut error = ErrorBody::new(
            codes::PERMISSION_RUN_SCOPE,
            format!(
                "{method} from agent run {} may use only a Run whose terminals are in its scope (project {}, or workspace {} \
                 when its project is shared); Run {run_id} {why}; use a Run bound to a terminal of your own project, or ask \
                 the owner to do this from their own client",
                identity.session, identity.project, identity.workspace
            ),
        );
        error.data = Some(json!({
            "session": identity.session,
            "workspace": identity.workspace,
            "project": identity.project,
            "workspace_only": identity.workspace_only,
            "requested_project": null,
        }));
        error
    };
    if bound.is_empty() {
        return Err(outside("is bound to no terminal"));
    }
    for terminal in bound {
        let Some((workspace, project)) = place_of(&terminal) else {
            return Err(outside("has a terminal this host no longer knows"));
        };
        require_run_scope(principal, method, Some(&workspace), project.as_deref())?;
    }
    Ok(())
}

/// The `from` field is how a caller would name another sender. A run never names one; an owner names only the coordinator.
fn sender_allowed(principal: &Principal, from: Option<String>) -> Result<(), ErrorBody> {
    let Some(from) = from else {
        return Ok(());
    };
    match principal.run() {
        Some(identity) => Err(ErrorBody::new(
            codes::ORCHESTRATION_SENDER_NOT_ALLOWED,
            format!(
                "a message from agent run {} is sent as its own session; drop the from field",
                identity.session
            ),
        )),
        None if from == COORDINATOR_SENDER => Ok(()),
        None => Err(invalid(format!(
            "an owner sends as the coordinator; `{from}` is not a sender of this Run"
        ))),
    }
}

/// The recipient a message names: the coordinator, or a task of `run`.
fn recipient_of(store: &Store, run: &str, to: &str) -> Result<OrchestrationRecipient, ErrorBody> {
    if to == COORDINATOR_SENDER {
        return Ok(OrchestrationRecipient::Coordinator);
    }
    match store.orchestration_task(to).map_err(store_error)? {
        Some(task) if task.run_id == run => Ok(OrchestrationRecipient::Task(to.to_owned())),
        _ => Err(ErrorBody::new(
            codes::ORCHESTRATION_TASK_NOT_FOUND,
            format!("no task `{to}` in this Run to address"),
        )),
    }
}

/// A message type this build accepts. `dispatch` and `worker_done` need dispatch settlement (AUTO-16, AUTO-17).
fn settable_kind(kind: OrchestrationMessageKind) -> Result<OrchestrationMessageKind, ErrorBody> {
    match kind {
        OrchestrationMessageKind::Unknown => {
            let words: Vec<&str> = OrchestrationMessageKind::ALL
                .iter()
                .map(|kind| kind.as_str())
                .collect();
            Err(invalid(format!(
                "type must be one of: {}",
                words.join(", ")
            )))
        }
        OrchestrationMessageKind::Dispatch | OrchestrationMessageKind::WorkerDone => {
            Err(ErrorBody::new(
                codes::ORCHESTRATION_MESSAGE_TYPE_DEFERRED,
                format!(
                    "a {} message needs dispatch settlement (AUTO-16, AUTO-17), which this build does not have yet; send \
                     status, question, handoff, escalation, merge_ready, decision_gate or heartbeat instead",
                    kind.as_str()
                ),
            ))
        }
        other => Ok(other),
    }
}

fn settable_priority(priority: OrchestrationPriority) -> Result<OrchestrationPriority, ErrorBody> {
    match priority {
        OrchestrationPriority::Unknown => Err(invalid("priority must be normal, high or urgent")),
        other => Ok(other),
    }
}

/// The payload as JSON text, at most [`MAX_PAYLOAD_BYTES`]; a null payload is no payload.
fn payload_text(payload: Option<Value>) -> Result<Option<String>, ErrorBody> {
    let Some(payload) = payload.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let text = payload.to_string();
    if text.len() > MAX_PAYLOAD_BYTES {
        return Err(invalid(format!(
            "a payload holds at most {MAX_PAYLOAD_BYTES} bytes of JSON"
        )));
    }
    Ok(Some(text))
}

/// The workspace and project of a terminal this host knows; a terminal it no longer knows has none (fail closed).
fn terminal_place(
    store: &Store,
    terminals: &TerminalManager,
    terminal: &str,
) -> Option<(String, Option<String>)> {
    let info = terminals.get(terminal).ok()?;
    let project = store
        .get_workspace(&info.workspace_id)
        .ok()?
        .map(|workspace| workspace.project_id);
    Some((info.workspace_id, project))
}

/// The subject a reply gets when the caller names none: `Re:` and the answered subject.
fn reply_subject(answered: &str) -> String {
    let subject = if answered.starts_with("Re: ") {
        answered.to_owned()
    } else {
        format!("Re: {answered}")
    };
    subject.chars().take(MAX_MESSAGE_SUBJECT_CHARS).collect()
}

fn message_view(row: OrchestrationMessageRow) -> OrchestrationMessage {
    let (to_kind, to) = match &row.to {
        OrchestrationRecipient::Coordinator => (
            MessageAddressKind::Coordinator,
            COORDINATOR_SENDER.to_owned(),
        ),
        OrchestrationRecipient::Task(task) => (MessageAddressKind::Task, task.clone()),
        OrchestrationRecipient::Session(session) => (MessageAddressKind::Session, session.clone()),
    };
    OrchestrationMessage {
        id: row.id,
        run_id: row.run_id,
        from: row.sender,
        to,
        to_kind,
        kind: kind_of(&row.kind),
        priority: priority_of(&row.priority),
        subject: row.subject,
        body: row.body,
        thread: row.thread_id,
        in_reply_to: row.in_reply_to,
        payload: row
            .payload
            .and_then(|text| serde_json::from_str(&text).ok()),
        read: row.read_at.is_some(),
        created_at_ms: row.created_at,
    }
}

fn kind_of(word: &str) -> OrchestrationMessageKind {
    OrchestrationMessageKind::ALL
        .into_iter()
        .find(|kind| kind.as_str() == word)
        .unwrap_or(OrchestrationMessageKind::Unknown)
}

fn priority_of(word: &str) -> OrchestrationPriority {
    match word {
        "normal" => OrchestrationPriority::Normal,
        "high" => OrchestrationPriority::High,
        "urgent" => OrchestrationPriority::Urgent,
        _ => OrchestrationPriority::Unknown,
    }
}

/// A message mutation's answer: the message as it is now, or none when a reset has removed it.
fn sent_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<MessageSent, ErrorBody> {
    let message = match receipt.subject_id.as_deref() {
        Some(id) => store.orchestration_message(id).map_err(store_error)?,
        None => None,
    };
    Ok(MessageSent {
        request_id: request,
        repeated,
        record_gone: message.is_none(),
        message: message.map(message_view),
    })
}

/// A check's answer: the messages the receipt lists, as they are now (read).
fn check_answer(
    store: &Store,
    request: String,
    receipt: &OrchestrationRequestRow,
    repeated: bool,
) -> Result<MessageCheck, ErrorBody> {
    let mut messages = Vec::new();
    for id in receipt.detail.lines().filter(|id| !id.is_empty()) {
        if let Some(row) = store.orchestration_message(id).map_err(store_error)? {
            messages.push(message_view(row));
        }
    }
    Ok(MessageCheck {
        request_id: request,
        repeated,
        run_id: receipt.run_id.clone().unwrap_or_default(),
        messages,
    })
}

async fn send(ctx: RequestCtx, params: MessageSendParams) -> Result<MessageSent, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let kind = settable_kind(params.kind)?;
    let priority = settable_priority(params.priority)?;
    let subject = checked_subject(&params.subject)?;
    let body = checked_body(&params.body)?;
    let payload = payload_text(params.payload)?;
    let to = non_blank(&params.to, "the recipient")?;
    let thread = optional_text(params.thread);
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let (run, terminal, from) = (params.run, params.terminal, params.from);
    let method = orchestration::MESSAGE_SEND;
    blocking(&ctx, move |store, _agents| {
        let speaker = speaker_of(&principal, store, run, terminal)?;
        sender_allowed(&principal, from)?;
        let hash = params_hash(&json!({
            "run": speaker.run_id,
            "sender": speaker.sender,
            "to": to,
            "type": kind.as_str(),
            "priority": priority.as_str(),
            "subject": subject,
            "body": body,
            "thread": thread,
            "payload": payload,
        }));
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            return sent_answer(store, request, &receipt, true);
        }
        require_run_in_scope(
            &principal,
            |terminal| terminal_place(store, &terminals, terminal),
            store,
            method,
            &speaker.run_id,
        )?;
        let recipient = recipient_of(store, &speaker.run_id, &to)?;
        let id = new_id();
        let thread_id = match thread {
            None => id.clone(),
            Some(thread) => {
                if !store
                    .orchestration_thread_exists(&speaker.run_id, &thread)
                    .map_err(store_error)?
                {
                    return Err(ErrorBody::new(
                        codes::ORCHESTRATION_MESSAGE_UNKNOWN,
                        format!("no thread `{thread}` in this Run"),
                    ));
                }
                thread
            }
        };
        let row = OrchestrationMessageRow {
            id,
            run_id: speaker.run_id.clone(),
            sender: speaker.sender,
            to: recipient,
            kind: kind.as_str().to_owned(),
            priority: priority.as_str().to_owned(),
            subject,
            body,
            thread_id,
            in_reply_to: None,
            payload,
            created_at: now_ms(),
            read_at: None,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::SendMessage(row),
        )?;
        sent_answer(store, request, &receipt, repeated)
    })
    .await
}

async fn check(ctx: RequestCtx, params: MessageCheckParams) -> Result<MessageCheck, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let (run, terminal) = (params.run, params.terminal);
    let method = orchestration::MESSAGE_CHECK;
    blocking(&ctx, move |store, _agents| {
        let speaker = speaker_of(&principal, store, run, terminal)?;
        let hash = params_hash(&json!({ "run": speaker.run_id, "sender": speaker.sender }));
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            return check_answer(store, request, &receipt, true);
        }
        require_run_in_scope(
            &principal,
            |terminal| terminal_place(store, &terminals, terminal),
            store,
            method,
            &speaker.run_id,
        )?;
        let change = OrchestrationChange::CheckInbox {
            run_id: speaker.run_id,
            recipient: speaker.address,
        };
        let (receipt, repeated) = apply(store, &request, method, &hash, change)?;
        check_answer(store, request, &receipt, repeated)
    })
    .await
}

async fn reply(ctx: RequestCtx, params: MessageReplyParams) -> Result<MessageSent, ErrorBody> {
    let request = request_id_of(params.request_id)?;
    let kind = settable_kind(params.kind.unwrap_or(OrchestrationMessageKind::Status))?;
    let priority = settable_priority(params.priority)?;
    let body = checked_body(&params.body)?;
    let subject = params.subject.as_deref().map(checked_subject).transpose()?;
    let payload = payload_text(params.payload)?;
    let message = non_blank(&params.message, "the message")?;
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let from = params.from;
    let method = orchestration::MESSAGE_REPLY;
    blocking(&ctx, move |store, _agents| {
        let original = store
            .orchestration_message(&message)
            .map_err(store_error)?
            .ok_or_else(|| message_not_found(&message))?;
        let speaker = speaker_of(&principal, store, Some(original.run_id.clone()), None)?;
        // Only the recipient of a message may answer it, as itself.
        if original.to != speaker.address {
            return Err(message_not_found(&message));
        }
        sender_allowed(&principal, from)?;
        let subject = subject.unwrap_or_else(|| reply_subject(&original.subject));
        let hash = params_hash(&json!({
            "message": original.id,
            "sender": speaker.sender,
            "type": kind.as_str(),
            "priority": priority.as_str(),
            "subject": subject,
            "body": body,
            "payload": payload,
        }));
        if let Some(receipt) = earlier(store, &request, method, &hash)? {
            return sent_answer(store, request, &receipt, true);
        }
        require_run_in_scope(
            &principal,
            |terminal| terminal_place(store, &terminals, terminal),
            store,
            method,
            &speaker.run_id,
        )?;
        let row = OrchestrationMessageRow {
            id: new_id(),
            run_id: speaker.run_id,
            sender: speaker.sender,
            to: OrchestrationRecipient::of_sender(&original.sender),
            kind: kind.as_str().to_owned(),
            priority: priority.as_str().to_owned(),
            subject,
            body,
            thread_id: original.thread_id,
            in_reply_to: Some(original.id),
            payload,
            created_at: now_ms(),
            read_at: None,
        };
        let (receipt, repeated) = apply(
            store,
            &request,
            method,
            &hash,
            OrchestrationChange::SendMessage(row),
        )?;
        sent_answer(store, request, &receipt, repeated)
    })
    .await
}

async fn inbox(ctx: RequestCtx, params: MessageInboxParams) -> Result<MessageInbox, ErrorBody> {
    let (principal, terminals) = (ctx.principal.clone(), ctx.state.terminals.clone());
    let (run, terminal, to) = (params.run, params.terminal, optional_text(params.to));
    let method = orchestration::MESSAGE_INBOX;
    blocking(&ctx, move |store, _agents| {
        let speaker = speaker_of(&principal, store, run, terminal)?;
        if !speaker.coordinator {
            return Err(ErrorBody::new(
                codes::ORCHESTRATION_NOT_COORDINATOR,
                format!(
                    "only the coordinator of Run {} reads its inbox; an agent reads its own messages with `orchestration check`",
                    speaker.run_id
                ),
            ));
        }
        require_run_in_scope(&principal, |terminal| terminal_place(store, &terminals, terminal), store, method, &speaker.run_id)?;
        let recipient = to
            .map(|to| recipient_of(store, &speaker.run_id, &to))
            .transpose()?;
        let rows = store
            .orchestration_messages(&speaker.run_id, recipient.as_ref())
            .map_err(store_error)?;
        Ok(MessageInbox {
            run_id: speaker.run_id,
            messages: rows.into_iter().map(message_view).collect(),
        })
    })
    .await
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
