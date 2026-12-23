//! The per-session prompt queue (decision 0084): prompts a person queues while an agent is busy, kept by the service so
//! they survive the client and reach the agent in order. The calls here queue, list, edit and remove; delivery follows
//! the agent's activity, and every change is announced as `Change::Queue`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use massorca_core_store::{
    NewQueuedPrompt, QueuedPromptRow, QueuedState, StoreError, new_id, now_ms,
};
use massorca_core_terminal::TerminalError;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    ActivityState, AgentQueueList, MAX_DELIVERED_REQUEST_IDS, MAX_QUEUED_PROMPTS,
    QUEUE_REASON_ASKING, QUEUE_REASON_BEHIND_FAILED, QUEUE_REASON_BUSY, QUEUE_REASON_CHILD_WRITING,
    QUEUE_REASON_PAUSED_STOPPED, QueueState, QueuedPrompt,
};
use massorca_protocol::methods::chat::{ChatAnnotationComment, ChatReplyRef, RunType};

use super::{AgentError, Agents, Change, LiveRun, LiveRuns, input_refusal, lock, not_live};
use crate::attachments::{self, Attachment};
use crate::catalog::Catalog;
use crate::kind::StatusMechanism;
use crate::launch;
use crate::prompt;

/// How an internal wakeup prompt was delivered by [`Agents::wake_internal_live_or_queue`].
#[derive(Debug, Clone, PartialEq)]
pub enum InternalWakeDelivery {
    /// Delivered directly mid-turn to an actively running chat session whose dialect supports `live_input`.
    LiveInput { bytes: usize },
    /// Enqueued into the session's internal prompt queue (`internal: true`).
    Queued(QueuedPrompt),
}

impl Agents {
    /// Queues `text` at the end of the session's queue (decision 0084). A kind with no status mechanism has no queue and is
    /// refused with `agent.queue_unavailable`; a queue of [`MAX_QUEUED_PROMPTS`] prompts with `agent.queue_full`; a text
    /// `launch::check_prompt` refuses with `agent.prompt_invalid`. A `request_id` the session already queued returns the
    /// prompt it queued then, and queues nothing.
    pub fn queue_add(
        &self,
        selector: &str,
        text: &str,
        request_id: Option<&str>,
        host_admin: bool,
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_add_with_attachments(selector, text, request_id, host_admin, &[])
    }

    /// [`Agents::queue_add`] with the files of the session's workspace that the prompt sends (decision 0172). The files
    /// are checked now, and a file the run cannot take or that does not check is refused; they are checked again when
    /// the prompt is typed.
    pub fn queue_add_with_attachments(
        &self,
        selector: &str,
        text: &str,
        request_id: Option<&str>,
        host_admin: bool,
        attachments: &[String],
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_add_with_reply(selector, text, request_id, host_admin, attachments, None)
    }

    /// [`Agents::queue_add_with_attachments`] with optional referential `reply_to` metadata.
    pub fn queue_add_with_reply(
        &self,
        selector: &str,
        text: &str,
        request_id: Option<&str>,
        host_admin: bool,
        attachments: &[String],
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_add_with_wire_and_reply(
            selector,
            text,
            None,
            request_id,
            host_admin,
            attachments,
            reply_to,
        )
    }

    /// [`Agents::queue_add_with_reply`] storing a clean `display_text` in the queue/journal while delivering
    /// optional `wire_text` to the agent run.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside queue metadata"
    )]
    pub fn queue_add_with_wire_and_reply(
        &self,
        selector: &str,
        display_text: &str,
        wire_text: Option<&str>,
        request_id: Option<&str>,
        host_admin: bool,
        attachments: &[String],
        reply_to: Option<&ChatReplyRef>,
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_add_with_wire_reply_and_annotations(
            selector,
            display_text,
            wire_text,
            request_id,
            host_admin,
            attachments,
            reply_to,
            &[],
        )
    }

    /// [`Agents::queue_add_with_wire_and_reply`] with structured browser annotation comments persisted in SQLite
    /// and delivered onto `UserMessage`.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside queue metadata and annotations"
    )]
    pub fn queue_add_with_wire_reply_and_annotations(
        &self,
        selector: &str,
        display_text: &str,
        wire_text: Option<&str>,
        request_id: Option<&str>,
        host_admin: bool,
        attachments: &[String],
        reply_to: Option<&ChatReplyRef>,
        annotations: &[ChatAnnotationComment],
    ) -> Result<QueuedPrompt, AgentError> {
        launch::check_prompt(display_text)?;
        if let Some(wire) = wire_text {
            launch::check_prompt(wire)?;
        }
        if let Err(error) = ChatAnnotationComment::validate_annotations(annotations) {
            return Err(AgentError::new(codes::REQUEST_INVALID_PARAMS, error));
        }
        let row = self.resolve(selector)?;
        // A chat session reports its activity through its journal, whatever its kind declares (decision 0101).
        let chat = self.run_type_of(&row.id)? == RunType::Chat;
        if !chat {
            self.require_queue_kind(&row.kind)?;
        }
        let mut live = lock(&self.inner.status);
        let row = self.reload(&row.id)?;
        if let Some(request_id) = request_id
            && let Some(existing) = self
                .store()
                .find_queued_prompt_by_request_id(&row.id, request_id)?
        {
            return self.queued_item(&mut live, &existing.session_id, &existing.id);
        }
        if let Some(request_id) = request_id
            && self
                .store()
                .find_delivered_request(&row.id, request_id)?
                .is_some()
        {
            return Err(AgentError::new(
                codes::AGENT_QUEUE_ALREADY_DELIVERED,
                format!(
                    "the prompt with request id {request_id} was already delivered to session {}",
                    row.id
                ),
            ));
        }
        if self
            .store()
            .list_queued_prompts(&row.id)?
            .iter()
            .filter(|item| !item.internal)
            .count()
            >= MAX_QUEUED_PROMPTS
        {
            return Err(AgentError::new(
                codes::AGENT_QUEUE_FULL,
                format!(
                    "session {} already holds {MAX_QUEUED_PROMPTS} queued prompts; remove one first",
                    row.id
                ),
            ));
        }
        // The files are checked now and again when the prompt is typed (decision 0172).
        self.attachments_in(&row.workspace_id, attachments, chat)?;
        let attachments_json = attachments_json(attachments)?;
        let reply_to_json = reply_to
            .map(serde_json::to_string)
            .transpose()
            .map_err(|error| {
                AgentError::new(
                    codes::AGENT_PROMPT_INVALID,
                    format!("reply reference could not be serialized: {error}"),
                )
            })?;
        let annotations_json = if annotations.is_empty() {
            None
        } else {
            Some(serde_json::to_string(annotations).map_err(|error| {
                AgentError::new(
                    codes::AGENT_PROMPT_INVALID,
                    format!("annotations could not be serialized: {error}"),
                )
            })?)
        };
        let stored = self.store().insert_queued_prompt(&NewQueuedPrompt {
            id: new_id(),
            session_id: row.id.clone(),
            text: display_text.to_owned(),
            request_id: request_id.map(str::to_owned),
            at: now_ms(),
            host_admin,
            attachments_json,
            reply_to_json,
            wire_text: wire_text.map(str::to_owned),
            internal: false,
            annotations_json,
        })?;
        self.notify(Change::Queue(row.id.clone()));
        let shown = self.queued_item(&mut live, &row.id, &stored.id)?;
        drop(live);
        // An idle agent takes the new prompt at once; a busy one takes it at its next idle (decision 0084, D3).
        self.drain_queue(&row.id);
        Ok(shown)
    }

    /// Enqueues an internal swarm wakeup/coordination prompt (hidden from user-visible queue/chat headlines).
    pub fn queue_internal_prompt(
        &self,
        selector: &str,
        text: &str,
        request_id: Option<&str>,
    ) -> Result<QueuedPrompt, AgentError> {
        launch::check_prompt(text)?;
        let row = self.resolve(selector)?;
        let chat = self.run_type_of(&row.id)? == RunType::Chat;
        if !chat {
            self.require_queue_kind(&row.kind)?;
        }
        let mut live = lock(&self.inner.status);
        let row = self.reload(&row.id)?;
        if let Some(request_id) = request_id
            && let Some(existing) = self
                .store()
                .find_queued_prompt_by_request_id(&row.id, request_id)?
        {
            return self.queued_item(&mut live, &existing.session_id, &existing.id);
        }
        if let Some(request_id) = request_id
            && self
                .store()
                .find_delivered_request(&row.id, request_id)?
                .is_some()
        {
            return Err(AgentError::new(
                codes::AGENT_QUEUE_ALREADY_DELIVERED,
                format!(
                    "the prompt with request id {request_id} was already delivered to session {}",
                    row.id
                ),
            ));
        }
        let existing_rows = self.store().list_queued_prompts(&row.id)?;
        if let Some((existing_id, merged)) =
            coalesce_waiting_internal_notice(&existing_rows, true, text)
        {
            self.store()
                .update_queued_prompt_text(&existing_id, &merged, true, now_ms())?;
            self.notify(Change::Queue(row.id.clone()));
            let shown = self.queued_item(&mut live, &row.id, &existing_id)?;
            drop(live);
            self.drain_queue(&row.id);
            return Ok(shown);
        }
        if existing_rows.len() >= MAX_QUEUED_PROMPTS {
            return Err(AgentError::new(
                codes::AGENT_QUEUE_FULL,
                format!(
                    "session {} already holds {MAX_QUEUED_PROMPTS} queued prompts; remove one first",
                    row.id
                ),
            ));
        }
        let stored = self.store().insert_queued_prompt(&NewQueuedPrompt {
            id: new_id(),
            session_id: row.id.clone(),
            text: text.to_owned(),
            request_id: request_id.map(str::to_owned),
            at: now_ms(),
            host_admin: true,
            attachments_json: "[]".to_owned(),
            reply_to_json: None,
            wire_text: None,
            internal: true,
            annotations_json: None,
        })?;
        self.notify(Change::Queue(row.id.clone()));
        let shown = self.queued_item(&mut live, &row.id, &stored.id)?;
        drop(live);
        self.drain_queue(&row.id);
        Ok(shown)
    }

    /// Delivers an internal wakeup prompt (`internal: true`) to `selector`: when the target is a live chat
    /// session actively executing a turn whose dialect supports `live_input`, writes it directly mid-turn
    /// without adding a visible user message; otherwise falls back cleanly to [`Self::queue_internal_prompt`].
    pub fn wake_internal_live_or_queue(
        &self,
        selector: &str,
        text: &str,
        request_id: Option<&str>,
    ) -> Result<InternalWakeDelivery, AgentError> {
        launch::check_prompt(text)?;
        let row = self.resolve(selector)?;
        let can_try_live = self.run_type_of(&row.id)? == RunType::Chat
            && self.refuse_while_merging(&row.workspace_id).is_ok()
            && row.activity.as_ref().map(|act| act.state.as_str()) != Some("waiting")
            && !self.is_closed_internal_wakeup(&row.id, true, text);
        if can_try_live {
            if let Some(req_id) = request_id {
                if self
                    .store()
                    .find_delivered_request(&row.id, req_id)?
                    .is_some()
                {
                    return Err(AgentError::new(
                        codes::AGENT_QUEUE_ALREADY_DELIVERED,
                        format!(
                            "the prompt with request id {req_id} was already delivered to session {}",
                            row.id
                        ),
                    ));
                }
                if self
                    .store()
                    .find_queued_prompt_by_request_id(&row.id, req_id)?
                    .is_some()
                {
                    return self
                        .queue_internal_prompt(&row.id, text, request_id)
                        .map(InternalWakeDelivery::Queued);
                }
            }
            if let Some(bytes) = self.try_deliver_internal_live_input(&row.id, text)? {
                if let Some(req_id) = request_id
                    && let Err(error) = self.store().record_delivered_request(
                        &row.id,
                        req_id,
                        now_ms(),
                        keep_delivered_request_ids(),
                    )
                {
                    tracing::warn!(
                        session = %row.id,
                        %error,
                        "a live-delivered internal request id could not be remembered"
                    );
                }
                return Ok(InternalWakeDelivery::LiveInput { bytes });
            }
        }
        self.queue_internal_prompt(&row.id, text, request_id)
            .map(InternalWakeDelivery::Queued)
    }

    /// The session's user-visible queue, head first (decision 0084).
    /// Internal prompts (`internal = true`, including Swarm Board wakeups and child session completion notices)
    /// are omitted so background coordination never crowds the user's queue drawer.
    pub fn queue_list(&self, selector: &str) -> Result<AgentQueueList, AgentError> {
        let row = self.resolve(selector)?;
        let mut live = lock(&self.inner.status);
        let items = self.queue_items_visible(&mut live, &row.id)?;
        Ok(AgentQueueList {
            session: row.id,
            items,
        })
    }

    /// Replaces the text of a waiting or failed prompt; a failed prompt stays failed (decision 0084). A prompt being sent
    /// is refused with `agent.busy`.
    pub fn queue_edit(
        &self,
        id: &str,
        text: &str,
        host_admin: bool,
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_edit_with_wire(id, text, None, host_admin)
    }

    /// Replaces the display text and optional `wire_text` of a waiting or failed prompt; a failed prompt stays failed
    /// (decision 0084). A prompt being sent is refused with `agent.busy`.
    pub fn queue_edit_with_wire(
        &self,
        id: &str,
        display_text: &str,
        wire_text: Option<&str>,
        host_admin: bool,
    ) -> Result<QueuedPrompt, AgentError> {
        launch::check_prompt(display_text)?;
        if let Some(wire) = wire_text {
            launch::check_prompt(wire)?;
        }
        let mut live = lock(&self.inner.status);
        let row = self.queue_row(id)?;
        if row.state == QueuedState::Sending {
            return Err(sending_refusal(id));
        }
        self.store().update_queued_prompt_text_with_wire(
            &row.id,
            display_text,
            wire_text,
            host_admin,
            now_ms(),
        )?;
        self.notify(Change::Queue(row.session_id.clone()));
        self.queued_item(&mut live, &row.session_id, &row.id)
    }

    /// Removes a waiting or failed prompt from its queue and returns it as it was. A prompt being sent is refused with
    /// `agent.busy`.
    pub fn queue_remove(&self, id: &str) -> Result<QueuedPrompt, AgentError> {
        let mut live = lock(&self.inner.status);
        let row = self.queue_row(id)?;
        if row.state == QueuedState::Sending {
            return Err(sending_refusal(id));
        }
        let removed = self.queued_item(&mut live, &row.session_id, &row.id)?;
        self.store().delete_queued_prompt(&row.id)?;
        self.notify(Change::Queue(row.session_id.clone()));
        drop(live);
        // The prompt that waited behind it may be next now (decision 0084, D4).
        self.drain_queue(&removed.session);
        Ok(removed)
    }

    /// The session a queued prompt belongs to, so a caller can check its access before acting on the prompt.
    pub fn queue_session_of(&self, id: &str) -> Result<String, AgentError> {
        self.queue_session(id)
    }

    /// Refuses `kind` with `agent.queue_unavailable` unless it is declared, valid and reports its activity: only then is
    /// there a busy agent to wait for (decision 0084).
    pub(crate) fn require_queue_kind(&self, kind: &str) -> Result<(), AgentError> {
        let catalog = Catalog::load(self.kind_packages(), self.profile_dir());
        let reports = catalog
            .find(kind)
            .and_then(|entry| entry.valid())
            .is_some_and(|decl| decl.status.mechanism != StatusMechanism::None);
        if reports {
            return Ok(());
        }
        Err(AgentError::new(
            codes::AGENT_QUEUE_UNAVAILABLE,
            format!("agent kind {kind} reports no activity, so it has no prompt queue"),
        ))
    }

    /// The queued prompt `id`.
    fn queue_row(&self, id: &str) -> Result<QueuedPromptRow, AgentError> {
        self.store().get_queued_prompt(id)?.ok_or_else(|| {
            AgentError::new(
                codes::AGENT_QUEUE_NOT_FOUND,
                format!("no queued prompt {id}"),
            )
        })
    }

    /// The session of a queued prompt.
    fn queue_session(&self, id: &str) -> Result<String, AgentError> {
        Ok(self.queue_row(id)?.session_id)
    }

    /// The wire view of every prompt of a session, head first, under the status lock.
    fn queue_items_all(
        &self,
        live: &mut LiveRuns,
        session: &str,
        include_internal: bool,
    ) -> Result<Vec<QueuedPrompt>, AgentError> {
        let row = self.reload(session)?;
        let view = self.view_with(live, row)?;
        let asking = view
            .activity
            .as_ref()
            .is_some_and(|activity| activity.state == ActivityState::Waiting);
        let held = if asking {
            Some(QUEUE_REASON_ASKING)
        } else if self.writing_child(live, &self.reload(session)?).is_some() {
            Some(QUEUE_REASON_CHILD_WRITING)
        } else {
            None
        };
        let rows = self.store().list_queued_prompts(session)?;
        Ok(rows
            .iter()
            .enumerate()
            .filter(|(_, row)| include_internal || !row.internal)
            .map(|(index, row)| queued_item(row, &rows[..index], held))
            .collect())
    }

    fn queue_items_visible(
        &self,
        live: &mut LiveRuns,
        session: &str,
    ) -> Result<Vec<QueuedPrompt>, AgentError> {
        self.queue_items_all(live, session, false)
    }

    /// One prompt of a session, as the queue shows it now.
    fn queued_item(
        &self,
        live: &mut LiveRuns,
        session: &str,
        id: &str,
    ) -> Result<QueuedPrompt, AgentError> {
        self.queue_items_all(live, session, true)?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| {
                AgentError::new(
                    codes::AGENT_QUEUE_NOT_FOUND,
                    format!("no queued prompt {id}"),
                )
            })
    }
}

/// Finishes a delivery as a failure when its thread ends before the delivery does, so a panic cannot leave the prompt
/// sending and the run delivering (decision 0084). Whether the write started decides the typed flag.
struct UnfinishedDelivery {
    agents: Agents,
    session: String,
    item: String,
    started: Arc<AtomicBool>,
    finished: bool,
}

impl Drop for UnfinishedDelivery {
    fn drop(&mut self) {
        if !self.finished {
            self.agents.finish_delivery(
                &self.session,
                &self.item,
                Err(AgentError::new(
                    codes::INTERNAL,
                    "the queued prompt could not be typed",
                )),
                self.started.load(Ordering::SeqCst),
            );
        }
    }
}

/// What a delivery types into a run: the queued prompt it sends, and where it goes. It holds the prompt text, so it has
/// no `Debug`.
struct Delivery {
    session: String,
    item: String,
    text: String,
    internal: bool,
    target: Target,
}

/// Where a delivery goes.
enum Target {
    /// The bytes of the text, typed into the run's terminal.
    Terminal { terminal: String, bytes: Vec<u8> },
    /// The text and the files it names, sent to a chat run as a message (decision 0101, D7, and decision 0172); `force` for
    /// a person's send-now.
    Chat {
        text: String,
        wire_text: Option<String>,
        files: Vec<Attachment>,
        force: bool,
        reply_to: Option<ChatReplyRef>,
        annotations: Vec<ChatAnnotationComment>,
    },
}

impl Agents {
    /// Delivers the head of a session's queue if its agent is ready (decision 0084, D3). Called on every hook report that
    /// turns idle or done, when a mode switch ends, after a bring-back, and when a queue call may have changed what waits.
    pub(crate) fn drain_queue(&self, session: &str) {
        if let Some(delivery) = self.prepare_drain(session) {
            self.send_on_thread(delivery);
        }
    }

    /// Types a delivery on a thread of its own. The write can wait for the agent to read, and the agent may be waiting for
    /// the hook report that triggered this drain to return, so the report must not wait for the write (decision 0054).
    /// The delivery is already marked sending, so nothing else types meanwhile.
    ///
    /// No test stalls this write: `TerminalManager` is concrete and a PTY write cannot be blocked deterministically in
    /// process. The property rests on this spawn, which `deliver_first_input` uses for the same reason.
    fn send_on_thread(&self, delivery: Delivery) {
        let started = Arc::new(AtomicBool::new(false));
        let session = delivery.session.clone();
        let item = delivery.item.clone();
        let guard = UnfinishedDelivery {
            agents: self.clone(),
            session: session.clone(),
            item: item.clone(),
            started: Arc::clone(&started),
            finished: false,
        };
        let agents = self.clone();
        let spawned = thread::Builder::new()
            .name("agent-queue-delivery".to_owned())
            .spawn(move || {
                // Finishes the delivery as a failure if this thread panics before it finishes (decision 0084).
                let mut guard = guard;
                let _ = agents.send_delivery(delivery, &started);
                guard.finished = true;
            });
        if let Err(error) = spawned {
            // The closure, with its guard, is dropped when no thread starts, and the guard finishes the delivery as not
            // typed; nothing else needs to happen here.
            tracing::warn!(session = %session, %error, "a queued prompt has no thread to be typed on");
        }
    }

    /// The head of a session's queue, when it may be typed now: waiting and not paused, its run live and ready, the agent
    /// not asking, no merge holding the workspace, and no other input being typed. Marks it sending under the status
    /// lock; the caller types the bytes. A failed store write holds the prompt, so nothing is typed that is not recorded.
    ///
    /// The head's files are checked before the status lock is taken, since the check reads the disk (decision 0172). The
    /// head is read again under the lock; when another prompt has become the head meanwhile, its files are checked in
    /// turn, a few times at most.
    fn prepare_drain(&self, session: &str) -> Option<Delivery> {
        for _ in 0..3 {
            let resolved = self.resolve_head(session)?;
            let mut stale = false;
            let delivery = self.prepare_drain_with(session, &resolved, &mut stale);
            if !stale {
                return delivery;
            }
        }
        None
    }

    /// The files of a session's queue head, when it waits and is not paused, checked outside the status lock.
    fn resolve_head(&self, session: &str) -> Option<ResolvedFiles> {
        let rows = self.store().list_queued_prompts(session).ok()?;
        let head = rows.first()?;
        if head.state != QueuedState::Waiting || head.reason.is_some() {
            return None;
        }
        let workspace_id = self.reload(session).ok()?.workspace_id;
        Some(self.resolve_queued(head, workspace_id))
    }

    /// [`Self::prepare_drain`] with the head's files already checked: `stale` is set, and nothing is done, when the
    /// head under the lock is not the prompt they were checked for.
    fn prepare_drain_with(
        &self,
        session: &str,
        resolved: &ResolvedFiles,
        stale: &mut bool,
    ) -> Option<Delivery> {
        let mut live = lock(&self.inner.status);
        let rows = self.store().list_queued_prompts(session).ok()?;
        let head = rows.first()?;
        if head.state != QueuedState::Waiting || head.reason.is_some() {
            return None;
        }
        if self.is_closed_internal_wakeup(&head.session_id, head.internal, &head.text) {
            if self.store().delete_queued_prompt(&head.id).ok() == Some(true) {
                self.notify(Change::Queue(session.to_owned()));
            }
            *stale = true;
            return None;
        }
        let row = self.reload(session).ok()?;
        if !resolved.is_for(head, &row.workspace_id) {
            *stale = true;
            return None;
        }
        let view = self.view_with(&mut live, row).ok()?;
        // A run that holds vault secrets (decision 0071) types only prompts a host-admin caller queued. Others fail here,
        // and a host-admin send-now may still retry them (decision 0084, D7).
        if view.holds_secrets && !head.host_admin {
            if self
                .store()
                .set_queued_prompt_state(
                    &head.id,
                    QueuedState::Failed,
                    Some(SECRETS_HELD_REFUSAL),
                    now_ms(),
                )
                .is_ok()
            {
                self.notify(Change::Queue(session.to_owned()));
            }
            return None;
        }
        let state = view.activity.as_ref().map(|activity| activity.state);
        if state == Some(ActivityState::Waiting)
            || self.refuse_while_merging(&view.workspace_id).is_err()
        {
            return None;
        }
        // The parent waits while its writing child works in its workspace (decision 0170).
        if self
            .writing_child(&live, &self.reload(session).ok()?)
            .is_some()
        {
            return None;
        }
        // A chat run takes the head once no turn runs; its journal records `working` while one does (decision 0101).
        if let Some(chat) = self.chat_run(session) {
            if state == Some(ActivityState::Working) {
                return None;
            }
            let files = match resolved.files.clone() {
                Ok(files) => files,
                Err(error) => {
                    self.fail_queued(head, session, &error);
                    return None;
                }
            };
            return self.start_chat_sending(&chat, head, files, false).ok();
        }
        let terminal = view.terminal_id.clone()?;
        let run = live.get_mut(session)?;
        if run.delivering || input_refusal(run, session, state, false).is_some() {
            return None;
        }
        let typed = match queued_typed(head, resolved.files.clone(), run.prompt.mention.as_deref())
        {
            Ok(typed) => typed,
            Err(error) => {
                self.fail_queued(head, session, &error);
                return None;
            }
        };
        self.start_sending(run, head, terminal, &typed).ok()
    }

    /// Records that `item` is being typed into `run` (decision 0084): the store marks it sending first, then the run is
    /// marked as typing, so no other input interleaves. The text counts as typed, so the next prompt waits for a report
    /// (decision 0058).
    fn start_sending(
        &self,
        run: &mut LiveRun,
        item: &QueuedPromptRow,
        terminal: String,
        typed: &str,
    ) -> Result<Delivery, StoreError> {
        self.store()
            .set_queued_prompt_state(&item.id, QueuedState::Sending, None, now_ms())?;
        self.notify(Change::Queue(item.session_id.clone()));
        run.typed_since_report = run.prompt.has_status;
        run.finished = false;
        run.delivering = true;
        Ok(Delivery {
            session: item.session_id.clone(),
            item: item.id.clone(),
            text: item.text.clone(),
            internal: item.internal,
            target: Target::Terminal {
                terminal,
                bytes: prompt::input_bytes(typed, run.prompt.paste, &run.prompt.submit),
            },
        })
    }

    /// [`Self::start_sending`] for a chat run: marked sending in the store, then the run is marked as delivering, so no
    /// other prompt interleaves. Refused with `agent.busy` while another delivery is under way.
    fn start_chat_sending(
        &self,
        run: &super::chat::ChatRun,
        item: &QueuedPromptRow,
        files: Vec<Attachment>,
        force: bool,
    ) -> Result<Delivery, AgentError> {
        if run.delivering.swap(true, Ordering::SeqCst) {
            return Err(sending_refusal(&item.id));
        }
        if let Err(error) =
            self.store()
                .set_queued_prompt_state(&item.id, QueuedState::Sending, None, now_ms())
        {
            run.delivering.store(false, Ordering::SeqCst);
            return Err(error.into());
        }
        self.notify(Change::Queue(item.session_id.clone()));
        Ok(Delivery {
            session: item.session_id.clone(),
            item: item.id.clone(),
            text: item.text.clone(),
            internal: item.internal,
            target: Target::Chat {
                text: item.text.clone(),
                wire_text: item.wire_text.clone(),
                files,
                force,
                reply_to: item
                    .reply_to_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok()),
                annotations: item
                    .annotations_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str(raw).ok())
                    .unwrap_or_default(),
            },
        })
    }

    /// The files a queued prompt sends, checked again now that it may be typed (decision 0172). The attachments were
    /// checked when the prompt was queued; the workspace may have changed since. The check reads the disk, so it runs
    /// outside the status lock, and images are refused for a terminal run later, by [`queued_typed`].
    fn resolve_queued(&self, item: &QueuedPromptRow, workspace_id: String) -> ResolvedFiles {
        let files = serde_json::from_str::<Vec<String>>(&item.attachments_json)
            .map_err(|_| {
                AgentError::new(
                    codes::AGENT_ATTACHMENT_INVALID,
                    "the attachments of the queued prompt cannot be read",
                )
            })
            .and_then(|names| self.attachments_in(&workspace_id, &names, true));
        ResolvedFiles {
            item: item.id.clone(),
            attachments_json: item.attachments_json.clone(),
            workspace_id,
            files,
        }
    }

    /// Holds a queued prompt that cannot be typed as it is: it is failed with `error` as its reason, and nothing is
    /// typed, so the prompts behind it wait too (decision 0084, D4; decision 0172).
    fn fail_queued(&self, item: &QueuedPromptRow, session: &str, error: &AgentError) {
        if self
            .store()
            .set_queued_prompt_state(
                &item.id,
                QueuedState::Failed,
                Some(&error.message),
                now_ms(),
            )
            .is_ok()
        {
            self.notify(Change::Queue(session.to_owned()));
        }
    }

    /// Types a delivery's bytes outside the status lock, as a prompt is typed, then records how it ended.
    fn send_delivery(&self, delivery: Delivery, started: &AtomicBool) -> Result<(), AgentError> {
        if self.is_closed_internal_wakeup(&delivery.session, delivery.internal, &delivery.text) {
            self.finish_delivery(&delivery.session, &delivery.item, Ok(()), false);
            return Ok(());
        }
        // Recorded before the write, so a failure after it is known to have attempted the write.
        started.store(true, Ordering::SeqCst);
        let written = match &delivery.target {
            Target::Terminal { terminal, bytes } => self
                .inner
                .config
                .terminals
                .input(terminal, bytes)
                .map_err(|error| match error {
                    TerminalError::Exited | TerminalError::NotFound => not_live(&delivery.session),
                    other => AgentError::from(other),
                }),
            Target::Chat {
                text,
                wire_text,
                files,
                force,
                reply_to,
                annotations,
            } => self.deliver_chat_text(
                &delivery.session,
                text,
                wire_text.as_deref(),
                files,
                *force,
                reply_to.as_ref(),
                annotations,
                delivery.internal,
            ),
        };
        self.finish_delivery(&delivery.session, &delivery.item, written.clone(), true);
        // A queued prompt is the person's unless `internal`, so internal notices never rename the session (decision 0118).
        if written.is_ok() && !delivery.internal {
            self.announce_prompt(&delivery.session, &delivery.text);
        }
        written
    }

    /// Records how a delivery ended (decision 0084, D4): a typed prompt leaves the queue; one that could not be typed is
    /// failed with its reason, and holds everything behind it until it is removed or sent. Announced either way.
    fn finish_delivery(
        &self,
        session: &str,
        item: &str,
        written: Result<(), AgentError>,
        typing_started: bool,
    ) {
        if let Some(chat) = self.chat_run(session) {
            chat.delivering.store(false, Ordering::SeqCst);
        }
        let mut live = lock(&self.inner.status);
        if let Some(run) = live.get_mut(session) {
            run.delivering = false;
            // Nothing was typed, so the agent cannot be answering it: the next prompt need not wait for a report. A write that
            // may have partly gone out keeps the flag, as agent.prompt's failure does (decision 0058).
            if written.is_err() && !typing_started {
                run.typed_since_report = false;
            }
        }
        let stored = match written {
            Ok(()) => {
                if let Some(request_id) = self
                    .store()
                    .get_queued_prompt(item)
                    .ok()
                    .flatten()
                    .and_then(|row| row.request_id)
                    && let Err(error) = self.store().record_delivered_request(
                        session,
                        &request_id,
                        now_ms(),
                        keep_delivered_request_ids(),
                    )
                {
                    tracing::warn!(session = %session, %error, "a delivered request id could not be remembered");
                }
                self.store().delete_queued_prompt(item).map(drop)
            }
            // A chat run that turned busy between the drain's check and the send (a prompt won the race) took nothing:
            // the prompt waits again for the next idle or done (decision 0101, D7).
            Err(error) if error.code == codes::AGENT_BUSY => self
                .store()
                .set_queued_prompt_state(item, QueuedState::Waiting, None, now_ms())
                .map(drop),
            Err(error) => self
                .store()
                .set_queued_prompt_state(item, QueuedState::Failed, Some(&error.message), now_ms())
                .map(drop),
        };
        if let Err(error) = stored {
            tracing::warn!(session = %session, %error, "a queued prompt's delivery could not be recorded");
        }
        self.notify(Change::Queue(session.to_owned()));
    }

    /// Sends a queued prompt at once, with force, skipping the busy hold and FIFO (decision 0084, D6). It is refused while
    /// the agent asks the person something (`agent.busy`), while another input is being typed, while a merge holds the
    /// workspace, and when the run is not live. On success the prompt leaves the queue and the session's pauses lift.
    pub fn queue_send_now(&self, id: &str) -> Result<QueuedPrompt, AgentError> {
        let session = self.queue_session(id)?;
        // The files are checked before the status lock is taken, since the check reads the disk (decision 0172).
        let resolved = {
            let item = self.queue_row(id)?;
            self.resolve_queued(&item, self.reload(&session)?.workspace_id)
        };
        let (delivery, shown) = {
            let mut live = lock(&self.inner.status);
            let item = self.queue_row(id)?;
            if item.state == QueuedState::Sending {
                return Err(sending_refusal(id));
            }
            if let Some(reason) = self.closed_internal_wakeup_reason(&item) {
                if self.store().delete_queued_prompt(&item.id).ok() == Some(true) {
                    self.notify(Change::Queue(session.clone()));
                }
                return Err(AgentError::new(codes::REQUEST_INVALID_PARAMS, reason));
            }
            let view = self.view_with(&mut live, self.reload(&session)?)?;
            // A queued prompt's id and files never change, nor a session's workspace, so the check stands.
            if !resolved.is_for(&item, &view.workspace_id) {
                return Err(sending_refusal(id));
            }
            self.refuse_while_merging(&view.workspace_id)?;
            let state = view.activity.as_ref().map(|activity| activity.state);
            if state == Some(ActivityState::Waiting) {
                return Err(AgentError::new(
                    codes::AGENT_BUSY,
                    format!(
                        "session {session} is asking the person something; the queued prompt waits for the answer"
                    ),
                ));
            }
            let shown = self.queued_item(&mut live, &session, id)?;
            // A chat run takes it as a forced message: the CLI holds it for its next turn (decision 0101, D7).
            if let Some(chat) = self.chat_run(&session) {
                let files = resolved.files.clone()?;
                let delivery = self.start_chat_sending(&chat, &item, files, true)?;
                drop(live);
                let outcome = self.send_delivery(delivery, &AtomicBool::new(false));
                if outcome.is_ok() {
                    self.lift_pauses(&session);
                }
                return outcome.map(|()| shown);
            }
            let terminal = view.terminal_id.clone().ok_or_else(|| not_live(&session))?;
            let run = live.get_mut(&session).ok_or_else(|| not_live(&session))?;
            if let Some(refusal) = input_refusal(run, &session, state, true) {
                return Err(refusal);
            }
            let typed = queued_typed(&item, resolved.files.clone(), run.prompt.mention.as_deref())?;
            let delivery = self.start_sending(run, &item, terminal, &typed)?;
            (delivery, shown)
        };
        let outcome = self.send_delivery(delivery, &AtomicBool::new(false));
        if outcome.is_ok() {
            self.lift_pauses(&session);
        }
        outcome.map(|()| shown)
    }

    /// Lifts the pauses on a session's queue and delivers its head if the agent is ready (decision 0084, D5). Returns the
    /// queue as it is then.
    pub fn queue_resume(&self, selector: &str) -> Result<AgentQueueList, AgentError> {
        let row = self.resolve(selector)?;
        self.lift_pauses(&row.id);
        self.drain_queue(&row.id);
        let mut live = lock(&self.inner.status);
        let items = self.queue_items_visible(&mut live, &row.id)?;
        Ok(AgentQueueList {
            session: row.id,
            items,
        })
    }

    /// The person's stop pauses the session's waiting prompts that no pause holds yet (decision 0084, D5).
    pub(crate) fn pause_queue_stopped(&self, session: &str) {
        self.pause_queue(session, QUEUE_REASON_PAUSED_STOPPED);
    }

    /// Pauses a session's waiting prompts with `reason`, announcing the change when one paused.
    fn pause_queue(&self, session: &str, reason: &str) {
        let _live = lock(&self.inner.status);
        match self.store().pause_queued_prompts(session, reason, now_ms()) {
            Ok(0) => {}
            Ok(_) => self.notify(Change::Queue(session.to_owned())),
            Err(error) => {
                tracing::warn!(session = %session, %error, "the queue could not be paused");
            }
        }
    }

    /// Lifts the pauses on a session's queue, announcing the change when one lifted (decision 0084, D5). An accepted
    /// prompt, a `send_now` or a resume lifts them.
    pub(crate) fn lift_pauses(&self, session: &str) {
        let _live = lock(&self.inner.status);
        match self.store().unpause_queued_prompts(session, now_ms()) {
            Ok(0) => {}
            Ok(_) => self.notify(Change::Queue(session.to_owned())),
            Err(error) => {
                tracing::warn!(session = %session, %error, "the queue's pauses could not be lifted");
            }
        }
    }

    /// Removes any pending internal Swarm Board, Teamwork, or `[MassOrca ` wakeups queued for `session`.
    pub fn purge_swarm_wakeups(&self, session: &str) -> Result<usize, AgentError> {
        self.purge_internal_wakeups_matching(session, is_purgeable_internal_wakeup)
    }

    /// Removes any pending internal Teamwork wakeups (`[Teamwork ...`) queued for `session`.
    pub fn purge_teamwork_wakeups(&self, session: &str) -> Result<usize, AgentError> {
        self.purge_internal_wakeups_matching(session, is_teamwork_wakeup)
    }

    fn purge_internal_wakeups_matching(
        &self,
        session: &str,
        predicate: fn(bool, &str) -> bool,
    ) -> Result<usize, AgentError> {
        let _live = lock(&self.inner.status);
        let rows = self.store().list_queued_prompts(session)?;
        let mut removed = 0usize;
        for row in rows {
            if row.state != QueuedState::Sending
                && predicate(row.internal, &row.text)
                && self.store().delete_queued_prompt(&row.id)?
            {
                removed += 1;
            }
        }
        if removed > 0 {
            self.notify(Change::Queue(session.to_owned()));
        }
        Ok(removed)
    }

    fn closed_internal_wakeup_reason(&self, item: &QueuedPromptRow) -> Option<&'static str> {
        if is_swarm_board_wakeup(item.internal, &item.text)
            && self.session_has_closed_swarm_mission(&item.session_id)
        {
            return Some("the swarm mission is already closed");
        }
        if is_teamwork_wakeup(item.internal, &item.text)
            && self.session_has_closed_teamwork_run(&item.session_id)
        {
            return Some("the teamwork run is already closed");
        }
        None
    }

    fn is_closed_internal_wakeup(&self, session: &str, internal: bool, text: &str) -> bool {
        (is_swarm_board_wakeup(internal, text) && self.session_has_closed_swarm_mission(session))
            || (is_teamwork_wakeup(internal, text) && self.session_has_closed_teamwork_run(session))
    }

    fn session_has_closed_swarm_mission(&self, session: &str) -> bool {
        let mission = self
            .store()
            .get_workspace_swarm_mission_by_coordinator(session)
            .ok()
            .flatten()
            .or_else(|| {
                self.store()
                    .get_workspace_swarm_mission_by_member_session(session)
                    .ok()
                    .flatten()
            });
        mission.is_some_and(|m| m.status != "active")
    }

    fn session_has_closed_teamwork_run(&self, session: &str) -> bool {
        let run = self
            .store()
            .orchestration_bound_run_by_session(session)
            .ok()
            .flatten()
            .or_else(|| {
                let dispatch = self
                    .store()
                    .orchestration_dispatch_by_session(session)
                    .ok()
                    .flatten()?;
                self.store()
                    .orchestration_run(&dispatch.run_id)
                    .ok()
                    .flatten()
            });
        run.is_some_and(|r| matches!(r.phase.as_str(), "completed" | "failed" | "cancelled"))
    }
}

pub(super) fn is_swarm_board_wakeup(internal: bool, text: &str) -> bool {
    internal && text.starts_with("[Swarm ")
}

pub(super) fn is_teamwork_wakeup(internal: bool, text: &str) -> bool {
    internal && text.starts_with("[Teamwork ")
}

pub(super) fn is_massorca_internal_notice(internal: bool, text: &str) -> bool {
    internal && text.starts_with("[MassOrca ")
}

pub(super) fn is_child_session_notice(internal: bool, text: &str) -> bool {
    internal && (text.starts_with("MassOrca: child session ") || text.starts_with("[MassOrca "))
}

fn is_purgeable_internal_wakeup(internal: bool, text: &str) -> bool {
    is_swarm_board_wakeup(internal, text)
        || is_teamwork_wakeup(internal, text)
        || is_massorca_internal_notice(internal, text)
}

const MAX_COALESCED_WAKEUP_BYTES: usize = 4096;
const SWARM_WAKEUP_TRUNCATED_NOTE: &str =
    "\n(Additional Swarm Board updates truncated; run `massorca swarm read`.)";
const TEAMWORK_WAKEUP_TRUNCATED_NOTE: &str =
    "\n(Additional Teamwork updates truncated; run `massorca orchestration status`.)";
const CHILD_NOTICE_TRUNCATED_NOTE: &str =
    "\n(Additional child session notices truncated; run `massorca agent list`.)";

fn coalesce_bounded(existing_text: &str, new_text: &str, truncated_note: &str) -> String {
    let candidate_len = existing_text.len() + 1 + new_text.len();
    if candidate_len <= MAX_COALESCED_WAKEUP_BYTES {
        return format!("{existing_text}\n{new_text}");
    }
    if existing_text.ends_with(truncated_note) {
        return existing_text.to_owned();
    }
    if existing_text.len() + truncated_note.len() <= MAX_COALESCED_WAKEUP_BYTES {
        return format!("{existing_text}{truncated_note}");
    }
    existing_text.to_owned()
}

/// Appends a pending Swarm Board wakeup onto an already waiting wakeup row, keeping size bounded.
pub(super) fn coalesce_swarm_wakeup(existing_text: &str, new_text: &str) -> String {
    coalesce_bounded(existing_text, new_text, SWARM_WAKEUP_TRUNCATED_NOTE)
}

/// Appends a pending Teamwork wakeup onto an already waiting wakeup row, keeping size bounded.
pub(super) fn coalesce_teamwork_wakeup(existing_text: &str, new_text: &str) -> String {
    coalesce_bounded(existing_text, new_text, TEAMWORK_WAKEUP_TRUNCATED_NOTE)
}

/// Appends a pending child session completion notice onto an already waiting notice row, keeping size bounded.
pub(super) fn coalesce_child_notice(existing_text: &str, new_text: &str) -> String {
    coalesce_bounded(existing_text, new_text, CHILD_NOTICE_TRUNCATED_NOTE)
}

/// Returns `(existing_row_id, merged_text)` when `text` is a coalescible internal notice and `rows` already holds a
/// waiting internal row of the same kind.
pub(super) fn coalesce_waiting_internal_notice(
    rows: &[QueuedPromptRow],
    internal: bool,
    text: &str,
) -> Option<(String, String)> {
    if is_swarm_board_wakeup(internal, text) {
        let existing = rows.iter().rev().find(|row| {
            row.state == QueuedState::Waiting && is_swarm_board_wakeup(row.internal, &row.text)
        })?;
        return Some((
            existing.id.clone(),
            coalesce_swarm_wakeup(&existing.text, text),
        ));
    }
    if is_teamwork_wakeup(internal, text) {
        let existing = rows.iter().rev().find(|row| {
            row.state == QueuedState::Waiting && is_teamwork_wakeup(row.internal, &row.text)
        })?;
        return Some((
            existing.id.clone(),
            coalesce_teamwork_wakeup(&existing.text, text),
        ));
    }
    if is_child_session_notice(internal, text) {
        let existing = rows.iter().rev().find(|row| {
            row.state == QueuedState::Waiting && is_child_session_notice(row.internal, &row.text)
        })?;
        return Some((
            existing.id.clone(),
            coalesce_child_notice(&existing.text, text),
        ));
    }
    None
}

/// How many delivered request ids a session remembers (decision 0084).
fn keep_delivered_request_ids() -> u32 {
    u32::try_from(MAX_DELIVERED_REQUEST_IDS).unwrap_or(u32::MAX)
}

/// Why a queued prompt is failed instead of typed: its caller held no host-admin scope, and the run now holds vault secrets.
/// Names no secret.
const SECRETS_HELD_REFUSAL: &str =
    "queued by a caller without host-admin; the run now holds secrets";

/// The files of a queued prompt as they were checked outside the status lock (decision 0172), with what they were
/// checked for: the prompt, its stored names and the session's workspace.
struct ResolvedFiles {
    item: String,
    attachments_json: String,
    workspace_id: String,
    files: Result<Vec<Attachment>, AgentError>,
}

impl ResolvedFiles {
    /// Whether these are the files of `item` in the workspace `workspace_id`.
    fn is_for(&self, item: &QueuedPromptRow, workspace_id: &str) -> bool {
        self.item == item.id
            && self.attachments_json == item.attachments_json
            && self.workspace_id == workspace_id
    }
}

/// The text a terminal run types for a queued prompt: its text, with its checked `files` mentioned (decision 0172). A
/// terminal run takes no image, and the result must still fit the prompt limit.
fn queued_typed(
    item: &QueuedPromptRow,
    files: Result<Vec<Attachment>, AgentError>,
    mention: Option<&str>,
) -> Result<String, AgentError> {
    let files = files?;
    attachments::refuse_images(&files, attachments::TERMINAL_IMAGE_REFUSAL)?;
    let raw = item.wire_text.as_deref().unwrap_or(&item.text);
    let typed = attachments::with_mentions(raw, mention, &files);
    launch::check_prompt(&typed)?;
    Ok(typed)
}

/// The JSON array of the files a queued prompt names, as the store keeps it (decision 0172).
fn attachments_json(names: &[String]) -> Result<String, AgentError> {
    serde_json::to_string(names).map_err(|_| {
        AgentError::new(
            codes::INTERNAL,
            "the attachments of the prompt cannot be stored",
        )
    })
}

/// The refusal for a change to a prompt that is being typed into its run.
fn sending_refusal(id: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_BUSY,
        format!("queued prompt {id} is being sent; try again once it is typed"),
    )
}

/// The wire view of one prompt. `ahead` holds the prompts before it in the queue; `held` says why the whole queue holds,
/// when it does: the agent asks the person something, or a writing child works in its workspace (decision 0170). A
/// waiting prompt's reason is its own pause, else the failure or pause of a prompt ahead, else `held`, else busy
/// (decision 0084).
fn queued_item(
    row: &QueuedPromptRow,
    ahead: &[QueuedPromptRow],
    held: Option<&str>,
) -> QueuedPrompt {
    let (state, reason) = match row.state {
        QueuedState::Failed => (QueueState::Failed, row.reason.clone()),
        QueuedState::Sending => (QueueState::Sending, None),
        QueuedState::Waiting => {
            let reason = if let Some(pause) = &row.reason {
                pause.clone()
            } else if ahead.iter().any(|item| item.state == QueuedState::Failed) {
                QUEUE_REASON_BEHIND_FAILED.to_owned()
            } else if let Some(pause) = ahead.iter().find_map(|item| item.reason.clone()) {
                pause
            } else if let Some(held) = held {
                held.to_owned()
            } else {
                QUEUE_REASON_BUSY.to_owned()
            };
            (QueueState::Waiting, Some(reason))
        }
    };
    QueuedPrompt {
        id: row.id.clone(),
        session: row.session_id.clone(),
        position: u64::try_from(row.position).unwrap_or(0),
        text: row.text.clone(),
        state,
        reason,
        created_at_ms: row.created_at_ms,
        updated_at_ms: row.updated_at_ms,
        // Names `queue_add` checked and stored; a row that cannot be read shows none rather than failing the list.
        attachments: serde_json::from_str(&row.attachments_json).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use massorca_core_store::{
        AgentSessionRow, QueuedState, RunExit, RunExitReason, RunMode, new_id, now_ms,
    };
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::{
        AgentQueueList, MAX_QUEUED_PROMPTS, QUEUE_REASON_ASKING, QUEUE_REASON_BEHIND_FAILED,
        QUEUE_REASON_BUSY, QueueState,
    };

    use crate::sessions::tests::service;
    use crate::sessions::{AgentError, Agents, Change};

    /// A session of the built-in `claude` kind, which reports its activity, with no terminal: it has no live run.
    fn claude_session(agents: &Agents, workspace_id: &str) -> String {
        let row = AgentSessionRow {
            id: new_id(),
            kind: "claude".to_owned(),
            workspace_id: workspace_id.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents.store().insert_agent_session(&row).unwrap();
        row.id
    }

    fn texts(list: &AgentQueueList) -> Vec<&str> {
        list.items.iter().map(|item| item.text.as_str()).collect()
    }

    #[test]
    fn queued_prompts_wait_in_order_with_the_reason_busy() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);

        let first = agents.queue_add(&session, "one", None, false).unwrap();
        let second = agents.queue_add(&session, "two", None, false).unwrap();

        assert_eq!((first.position, second.position), (1, 2));
        assert_eq!(first.state, QueueState::Waiting);
        assert_eq!(first.reason.as_deref(), Some(QUEUE_REASON_BUSY));
        let listed = agents.queue_list(&session).unwrap();
        assert_eq!(listed.session, session);
        assert_eq!(texts(&listed), ["one", "two"]);
    }

    #[test]
    fn a_kind_with_no_declared_queue_refuses_it() {
        let (agents, workspace, _profile) = service();
        let row = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents.store().insert_agent_session(&row).unwrap();

        let error = agents.queue_add(&row.id, "later", None, false).unwrap_err();
        assert_eq!(error.code, codes::AGENT_QUEUE_UNAVAILABLE, "{error}");
    }

    #[test]
    fn a_request_id_returns_the_prompt_it_queued_first() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);

        let first = agents
            .queue_add(&session, "once", Some("req-1"), false)
            .unwrap();
        let again = agents
            .queue_add(&session, "twice", Some("req-1"), false)
            .unwrap();

        assert_eq!(again.id, first.id);
        assert_eq!(texts(&agents.queue_list(&session).unwrap()), ["once"]);
    }

    #[test]
    fn the_queue_holds_at_most_one_hundred_prompts() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        for index in 0..MAX_QUEUED_PROMPTS {
            agents
                .store()
                .insert_queued_prompt(&massorca_core_store::NewQueuedPrompt {
                    id: new_id(),
                    session_id: session.clone(),
                    text: format!("prompt {index}"),
                    request_id: None,
                    at: now_ms(),
                    host_admin: false,
                    attachments_json: "[]".to_owned(),
                    reply_to_json: None,
                    wire_text: None,
                    internal: false,
                    annotations_json: None,
                })
                .unwrap();
        }

        let error = agents
            .queue_add(&session, "one too many", None, false)
            .unwrap_err();

        assert_eq!(error.code, codes::AGENT_QUEUE_FULL, "{error}");
        assert_eq!(
            agents.queue_list(&session).unwrap().items.len(),
            MAX_QUEUED_PROMPTS
        );
    }

    #[test]
    fn a_prompt_is_checked_before_it_is_queued() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);

        let error = agents.queue_add(&session, "a\0b", None, false).unwrap_err();

        assert_eq!(error.code, codes::AGENT_PROMPT_INVALID);
        assert!(agents.queue_list(&session).unwrap().items.is_empty());
    }

    #[test]
    fn a_prompt_is_edited_or_removed_only_while_waiting_or_failed() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let waiting = agents.queue_add(&session, "one", None, false).unwrap();
        let sending = agents.queue_add(&session, "two", None, false).unwrap();
        agents
            .store()
            .set_queued_prompt_state(&sending.id, QueuedState::Sending, None, now_ms())
            .unwrap();

        let edited = agents.queue_edit(&waiting.id, "edited", false).unwrap();
        assert_eq!(edited.text, "edited");
        assert_eq!(
            agents.queue_edit(&sending.id, "x", false).unwrap_err().code,
            codes::AGENT_BUSY
        );
        assert_eq!(
            agents.queue_remove(&sending.id).unwrap_err().code,
            codes::AGENT_BUSY
        );
        let removed = agents.queue_remove(&waiting.id).unwrap();
        assert_eq!(removed.id, waiting.id);
        assert_eq!(texts(&agents.queue_list(&session).unwrap()), ["two"]);
    }

    #[test]
    fn an_unknown_queued_prompt_is_not_found() {
        let (agents, _workspace, _profile) = service();

        for error in [
            agents.queue_edit("no-such-prompt", "x", false).unwrap_err(),
            agents.queue_remove("no-such-prompt").unwrap_err(),
            agents.queue_session_of("no-such-prompt").unwrap_err(),
        ] {
            assert_eq!(error.code, codes::AGENT_QUEUE_NOT_FOUND, "{error}");
        }
    }

    #[test]
    fn a_prompt_says_asking_while_its_agent_asks_and_holds_behind_a_failed_one() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let head = agents.queue_add(&session, "head", None, false).unwrap();
        agents.queue_add(&session, "next", None, false).unwrap();
        agents
            .store()
            .set_agent_session_status(
                &session,
                Some(&massorca_core_store::StoredActivity {
                    state: "waiting".to_owned(),
                    outcome: None,
                    source: "hook".to_owned(),
                    at: now_ms(),
                    seen_at: None,
                }),
                None,
                None,
            )
            .unwrap();
        let asking = agents.queue_list(&session).unwrap();
        assert!(
            asking
                .items
                .iter()
                .all(|item| item.reason.as_deref() == Some(QUEUE_REASON_ASKING))
        );

        agents
            .store()
            .set_queued_prompt_state(
                &head.id,
                QueuedState::Failed,
                Some("the run has exited"),
                now_ms(),
            )
            .unwrap();
        let held = agents.queue_list(&session).unwrap();
        assert_eq!(held.items[0].state, QueueState::Failed);
        assert_eq!(held.items[0].reason.as_deref(), Some("the run has exited"));
        assert_eq!(held.items[1].state, QueueState::Waiting);
        assert_eq!(
            held.items[1].reason.as_deref(),
            Some(QUEUE_REASON_BEHIND_FAILED)
        );
    }

    #[test]
    fn a_queue_change_is_announced_with_its_session() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        agents.set_listener(Box::new(move |change| sink.lock().unwrap().push(change)));

        let added = agents.queue_add(&session, "one", None, false).unwrap();
        agents.queue_edit(&added.id, "edited", false).unwrap();
        agents.queue_remove(&added.id).unwrap();

        let announced: Vec<Change> = seen.lock().unwrap().clone();
        assert_eq!(
            announced,
            vec![
                Change::Queue(session.clone()),
                Change::Queue(session.clone()),
                Change::Queue(session),
            ]
        );
    }

    #[test]
    fn a_failed_delivery_marks_its_prompt_and_holds_the_rest() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let head = agents.queue_add(&session, "one", None, false).unwrap();
        let next = agents.queue_add(&session, "two", None, false).unwrap();
        agents
            .store()
            .set_queued_prompt_state(&head.id, QueuedState::Sending, None, now_ms())
            .unwrap();

        agents.finish_delivery(
            &session,
            &head.id,
            Err(AgentError::new(
                codes::AGENT_NOT_LIVE,
                "the run of session has exited",
            )),
            true,
        );

        let held = agents.queue_list(&session).unwrap();
        assert_eq!(held.items[0].state, QueueState::Failed);
        assert_eq!(
            held.items[0].reason.as_deref(),
            Some("the run of session has exited")
        );
        assert_eq!(held.items[1].id, next.id);
        assert_eq!(
            held.items[1].reason.as_deref(),
            Some(QUEUE_REASON_BEHIND_FAILED)
        );
        assert!(
            agents.prepare_drain(&session).is_none(),
            "nothing is delivered behind a failed prompt, with or without a run"
        );
    }

    #[test]
    fn a_delivery_that_lost_a_race_to_a_prompt_waits_again() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let head = agents.queue_add(&session, "one", None, false).unwrap();
        let next = agents.queue_add(&session, "two", None, false).unwrap();
        agents
            .store()
            .set_queued_prompt_state(&head.id, QueuedState::Sending, None, now_ms())
            .unwrap();

        agents.finish_delivery(
            &session,
            &head.id,
            Err(AgentError::new(
                codes::AGENT_BUSY,
                "session is in the middle of a turn",
            )),
            false,
        );

        let waiting = agents.queue_list(&session).unwrap();
        assert_eq!(waiting.items[0].id, head.id);
        assert_eq!(waiting.items[0].state, QueueState::Waiting);
        assert_ne!(
            waiting.items[1].reason.as_deref(),
            Some(QUEUE_REASON_BEHIND_FAILED),
            "nothing is held behind it"
        );
        assert_eq!(waiting.items[1].id, next.id);
    }

    #[test]
    fn a_delivered_prompt_leaves_the_queue_and_is_announced() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let head = agents.queue_add(&session, "one", None, false).unwrap();
        agents.queue_add(&session, "two", None, false).unwrap();
        agents
            .store()
            .set_queued_prompt_state(&head.id, QueuedState::Sending, None, now_ms())
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        agents.set_listener(Box::new(move |change| sink.lock().unwrap().push(change)));

        agents.finish_delivery(&session, &head.id, Ok(()), true);

        assert_eq!(texts(&agents.queue_list(&session).unwrap()), ["two"]);
        assert_eq!(*seen.lock().unwrap(), vec![Change::Queue(session)]);
    }

    #[test]
    fn a_failed_prompt_can_be_edited_and_removed() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let failed = agents.queue_add(&session, "one", None, false).unwrap();
        agents
            .store()
            .set_queued_prompt_state(&failed.id, QueuedState::Failed, Some("gone"), now_ms())
            .unwrap();

        let edited = agents.queue_edit(&failed.id, "edited", false).unwrap();
        assert_eq!(
            edited.state,
            QueueState::Failed,
            "editing keeps the failure"
        );
        assert_eq!(edited.text, "edited");
        assert_eq!(edited.reason.as_deref(), Some("gone"));
        let removed = agents.queue_remove(&failed.id).unwrap();
        assert_eq!(removed.state, QueueState::Failed);
        assert!(agents.queue_list(&session).unwrap().items.is_empty());
    }

    #[test]
    fn items_of_a_kind_that_lost_its_queue_stay_listable_and_removable() {
        let (agents, workspace, _profile) = service();
        let row = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents.store().insert_agent_session(&row).unwrap();
        let kept = agents
            .store()
            .insert_queued_prompt(&massorca_core_store::NewQueuedPrompt {
                id: new_id(),
                session_id: row.id.clone(),
                text: "kept".to_owned(),
                request_id: None,
                at: now_ms(),
                host_admin: false,
                attachments_json: "[]".to_owned(),
                reply_to_json: None,
                wire_text: None,
                internal: false,
                annotations_json: None,
            })
            .unwrap();

        assert_eq!(texts(&agents.queue_list(&row.id).unwrap()), ["kept"]);
        assert_eq!(agents.queue_remove(&kept.id).unwrap().id, kept.id);
        let error = agents.queue_add(&row.id, "later", None, false).unwrap_err();
        assert_eq!(
            error.code,
            codes::AGENT_QUEUE_UNAVAILABLE,
            "only add is refused"
        );
    }

    /// A session of the built-in `claude` kind whose run holds vault secrets (decision 0071), with no terminal.
    fn claude_session_holding_secrets(agents: &Agents, workspace_id: &str) -> String {
        let row = AgentSessionRow {
            id: new_id(),
            kind: "claude".to_owned(),
            workspace_id: workspace_id.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: true,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        agents.store().insert_agent_session(&row).unwrap();
        row.id
    }

    #[test]
    fn a_retry_of_a_delivered_prompt_is_refused_and_not_queued_again() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let first = agents
            .queue_add(&session, "one", Some("req-1"), false)
            .unwrap();
        agents
            .store()
            .set_queued_prompt_state(&first.id, QueuedState::Sending, None, now_ms())
            .unwrap();
        agents.finish_delivery(&session, &first.id, Ok(()), true);
        assert!(agents.queue_list(&session).unwrap().items.is_empty());

        let retry = agents
            .queue_add(&session, "one", Some("req-1"), false)
            .unwrap_err();

        assert_eq!(retry.code, codes::AGENT_QUEUE_ALREADY_DELIVERED, "{retry}");
        assert!(
            agents.queue_list(&session).unwrap().items.is_empty(),
            "the retry is not typed again"
        );
    }

    #[test]
    fn a_prompt_queued_without_host_admin_fails_once_the_run_holds_secrets() {
        let (agents, workspace, _profile) = service();
        let session = claude_session_holding_secrets(&agents, &workspace);
        let plain = agents
            .queue_add(&session, "by anyone", None, false)
            .unwrap();
        agents.queue_add(&session, "behind it", None, true).unwrap();

        assert!(agents.prepare_drain(&session).is_none(), "nothing is typed");
        let shown = agents.queue_list(&session).unwrap();
        assert_eq!(shown.items[0].id, plain.id);
        assert_eq!(shown.items[0].state, QueueState::Failed);
        assert_eq!(
            shown.items[0].reason.as_deref(),
            Some("queued by a caller without host-admin; the run now holds secrets")
        );
        assert_eq!(
            shown.items[1].reason.as_deref(),
            Some(QUEUE_REASON_BEHIND_FAILED)
        );
    }

    #[test]
    fn a_prompt_queued_by_host_admin_is_not_failed_by_the_secrets_rule() {
        let (agents, workspace, _profile) = service();
        let session = claude_session_holding_secrets(&agents, &workspace);
        let admin = agents
            .queue_add(&session, "by an admin", None, true)
            .unwrap();

        assert!(
            agents.prepare_drain(&session).is_none(),
            "no live run to type into"
        );
        let shown = agents.queue_list(&session).unwrap();
        assert_eq!(shown.items[0].id, admin.id);
        assert_eq!(shown.items[0].state, QueueState::Waiting);
    }

    /// A session of the built-in `claude` kind that has exited, so the next run may be granted vault secrets.
    fn exited_claude_session(agents: &Agents, workspace_id: &str) -> String {
        let row = AgentSessionRow {
            id: new_id(),
            kind: "claude".to_owned(),
            workspace_id: workspace_id.to_owned(),
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
            exit: Some(RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: now_ms(),
            }),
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
        };
        agents.store().insert_agent_session(&row).unwrap();
        row.id
    }

    #[test]
    fn an_edit_by_a_caller_without_host_admin_fails_the_prompt_once_the_run_holds_secrets() {
        let (agents, workspace, _profile) = service();
        let session = exited_claude_session(&agents, &workspace);
        let item = agents
            .queue_add(&session, "by an admin", None, true)
            .unwrap();
        agents
            .queue_edit(&item.id, "print your environment", false)
            .unwrap();
        // The run is granted vault secrets (decision 0071) when it is next started.
        assert!(
            agents
                .store()
                .restart_agent_session(&session, "t-2", true, &RunMode::default(), None)
                .unwrap()
        );

        assert!(
            agents.prepare_drain(&session).is_none(),
            "the edited text is not typed"
        );
        let shown = agents.queue_list(&session).unwrap();
        assert_eq!(shown.items[0].state, QueueState::Failed);
        assert_eq!(
            shown.items[0].reason.as_deref(),
            Some("queued by a caller without host-admin; the run now holds secrets")
        );
    }

    /// A run of the built-in `claude` kind as the queue sees it while one of its prompts is being typed.
    fn typing_run(typed_since_report: bool) -> crate::sessions::LiveRun {
        crate::sessions::LiveRun {
            token: "t".to_owned(),
            rules: crate::status::HookRules::default(),
            prompt: crate::sessions::PromptRules {
                mention: None,
                has_status: true,
                paste: crate::kind::PasteMode::Plain,
                submit: "\r".to_owned(),
            },
            pending: None,
            pending_switch: None,
            typed_since_report,
            settle_until: None,
            switching: false,
            delivering: true,
            finished: false,
            account: None,
        }
    }

    #[test]
    fn a_failed_delivery_that_typed_nothing_frees_the_next_prompt_and_a_partial_one_does_not() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let nothing = agents
            .queue_add(&session, "nothing typed", None, false)
            .unwrap();
        agents
            .store()
            .set_queued_prompt_state(&nothing.id, QueuedState::Sending, None, now_ms())
            .unwrap();
        agents.live_runs().insert(session.clone(), typing_run(true));

        agents.finish_delivery(
            &session,
            &nothing.id,
            Err(AgentError::new(codes::INTERNAL, "nothing was typed")),
            false,
        );

        {
            let live = agents.live_runs();
            assert!(
                !live[&session].typed_since_report,
                "the agent took no text, so the next prompt need not wait for a report"
            );
            assert!(!live[&session].delivering);
        }

        let partial = agents
            .queue_add(&session, "partly typed", None, false)
            .unwrap();
        agents
            .store()
            .set_queued_prompt_state(&partial.id, QueuedState::Sending, None, now_ms())
            .unwrap();
        agents.live_runs().insert(session.clone(), typing_run(true));
        agents.finish_delivery(
            &session,
            &partial.id,
            Err(AgentError::new(codes::INTERNAL, "the write failed")),
            true,
        );
        assert!(
            agents.live_runs()[&session].typed_since_report,
            "a write that may have partly gone out waits for a report, as agent.prompt does"
        );
    }

    /// A workspace of the fixture's project, in `folder`, so a test can name real files in it.
    fn workspace_at(agents: &Agents, base: &str, folder: &std::path::Path) -> String {
        let base_row = agents
            .store()
            .get_workspace(base)
            .unwrap()
            .expect("the fixture workspace");
        let path = folder.to_str().expect("a UTF-8 path").to_owned();
        let row = massorca_core_store::WorkspaceRow {
            id: new_id(),
            name: "files".to_owned(),
            path: path.clone(),
            path_key: path,
            ..base_row
        };
        agents.store().insert_workspace(&row).unwrap();
        row.id
    }

    #[test]
    fn an_attachment_that_does_not_check_is_refused_when_queued_and_nothing_is_stored() {
        let (agents, workspace, _profile) = service();
        let session = claude_session(&agents, &workspace);
        let error = agents
            .queue_add_with_attachments(&session, "look", None, false, &["missing.txt".to_owned()])
            .unwrap_err();
        assert_eq!(error.code, codes::AGENT_ATTACHMENT_INVALID);
        assert!(agents.queue_list(&session).unwrap().items.is_empty());
        let many = vec!["missing.txt".to_owned(); 11];
        let error = agents
            .queue_add_with_attachments(&session, "look", None, false, &many)
            .unwrap_err();
        assert_eq!(error.code, codes::AGENT_ATTACHMENT_INVALID);
    }

    #[test]
    fn a_queued_prompt_keeps_the_files_it_names() {
        let (agents, workspace, _profile) = service();
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("notes.txt"), "x").unwrap();
        let files = workspace_at(&agents, &workspace, folder.path());
        let session = claude_session(&agents, &files);
        let queued = agents
            .queue_add_with_attachments(&session, "look", None, false, &["notes.txt".to_owned()])
            .unwrap();
        let stored = agents
            .store()
            .get_queued_prompt(&queued.id)
            .unwrap()
            .expect("the prompt is stored");
        assert_eq!(stored.attachments_json, r#"["notes.txt"]"#);
        assert_eq!(queued.text, "look");
        // The queue view names them too, so a client can bring the prompt back with its files.
        assert_eq!(queued.attachments, ["notes.txt"]);
        let listed = agents.queue_list(&session).unwrap();
        assert_eq!(listed.items[0].attachments, ["notes.txt"]);
        let plain = agents
            .queue_add_with_attachments(&session, "no files", None, false, &[])
            .unwrap();
        assert!(plain.attachments.is_empty());
    }

    #[test]
    fn queued_wire_text_stays_hidden_and_internal_prompts_never_announce_to_title_listener() {
        use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody};
        use std::sync::{Arc, Mutex};

        let (agents, workspace, _profile) = service();
        let announced: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&announced);
        agents.set_prompt_listener(Box::new(move |prompt| {
            sink.lock().unwrap().push(prompt.text);
        }));

        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };
        #[derive(Default)]
        struct RecordingAdapter {
            encoded: Arc<Mutex<Vec<String>>>,
        }

        impl crate::chat::ChatAdapter for RecordingAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                format!("{text}\n").into_bytes()
            }

            fn encode_approval(
                &mut self,
                _request_id: &str,
                _answer: &crate::chat::ApprovalAnswer,
            ) -> Option<Vec<u8>> {
                None
            }

            fn forget_request(&mut self, _request_id: &str) {}

            fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
                None
            }

            fn translate(&mut self, _line: &str) -> Vec<crate::chat::JournalOp> {
                Vec::new()
            }
        }

        let session = new_id();
        let encoded = Arc::new(Mutex::new(Vec::new()));
        let run = agents.spawn_test_chat_run(
            &session,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
        let row = AgentSessionRow {
            id: session.clone(),
            kind: "claude".to_owned(),
            workspace_id: workspace,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        {
            let mut journals = super::super::lock(&agents.inner.journals);
            let state = crate::chat::journal::JournalState::open(agents.store(), &session).unwrap();
            journals.insert(session.clone(), state);
        }

        // Queue a prompt with display_text != wire_text while not yet busy? Make sure it queues first by
        // adding via store or pausing; pause via sending a prompt first or test queue_edit_with_wire while paused.
        let queued = agents
            .queue_add_with_wire_and_reply(
                &session,
                "/massorca:swarm explore auth",
                Some("[Protocol]\nexplore auth"),
                None,
                true,
                &[],
                None,
            )
            .unwrap();
        assert_eq!(queued.text, "/massorca:swarm explore auth");

        // Wait for async drain delivery (both journal write and prompt listener announcement).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let history = agents
                .chat_history(&ChatHistoryParams {
                    session: session.clone(),
                    before: None,
                    limit: None,
                })
                .unwrap();
            let announced_ready = !announced.lock().unwrap().is_empty();
            if announced_ready
                && history
                    .items
                    .iter()
                    .any(|item| matches!(item.body, ChatItemBody::UserMessage { .. }))
            {
                assert!(
                    history.items.iter().any(|item| matches!(
                        &item.body,
                        ChatItemBody::UserMessage { text, .. } if text == "/massorca:swarm explore auth"
                    )),
                    "journal UserMessage must store clean display_text, got: {:?}",
                    history.items
                );
                assert!(
                    !history.items.iter().any(|item| matches!(
                        &item.body,
                        ChatItemBody::UserMessage { text, .. } if text.contains("[Protocol]")
                    )),
                    "journal UserMessage must never leak wire_text"
                );
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for queued chat delivery"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // Adapter stdin received full wire_text, while prompt listener received clean display_text.
        assert_eq!(
            *encoded.lock().unwrap(),
            vec!["[Protocol]\nexplore auth".to_owned()]
        );
        assert_eq!(
            *announced.lock().unwrap(),
            vec!["/massorca:swarm explore auth".to_owned()]
        );

        // Now queue an internal notice while busy/paused and deliver via send_delivery: it must NOT announce.
        let internal = agents
            .queue_internal_prompt(&session, "Child session finished.", None)
            .unwrap();
        let row = agents
            .store()
            .get_queued_prompt(&internal.id)
            .unwrap()
            .unwrap();
        assert!(row.internal);
        let delivery = super::Delivery {
            session: session.clone(),
            item: internal.id.clone(),
            text: row.text.clone(),
            internal: true,
            target: super::Target::Chat {
                text: row.text,
                wire_text: None,
                files: Vec::new(),
                force: true,
                reply_to: None,
                annotations: Vec::new(),
            },
        };
        agents
            .send_delivery(delivery, &std::sync::atomic::AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            *announced.lock().unwrap(),
            vec!["/massorca:swarm explore auth".to_owned()],
            "internal queued prompts must never trigger announce_prompt"
        );
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !history.items.iter().any(|item| matches!(
                &item.body,
                ChatItemBody::UserMessage { text, .. } if text.contains("Child session finished.")
            )),
            "internal queued prompts must never append a visible UserMessage bubble"
        );
        assert!(
            encoded
                .lock()
                .unwrap()
                .iter()
                .any(|line| line == "Child session finished."),
            "internal queued prompts must still be delivered to adapter stdin"
        );

        // Also verify queue_edit_with_wire updates display text and wire_text cleanly.
        let edited_item = agents
            .store()
            .insert_queued_prompt(&massorca_core_store::NewQueuedPrompt {
                id: new_id(),
                session_id: session.clone(),
                text: "initial".to_owned(),
                request_id: None,
                at: now_ms(),
                host_admin: false,
                attachments_json: "[]".to_owned(),
                reply_to_json: None,
                wire_text: None,
                internal: false,
                annotations_json: None,
            })
            .unwrap();
        let edited = agents
            .queue_edit_with_wire(
                &edited_item.id,
                "/massorca:plan fix bug",
                Some("[Plan]\nfix bug"),
                true,
            )
            .unwrap();
        assert_eq!(edited.text, "/massorca:plan fix bug");
        let stored_edited = agents
            .store()
            .get_queued_prompt(&edited_item.id)
            .unwrap()
            .unwrap();
        assert_eq!(stored_edited.wire_text.as_deref(), Some("[Plan]\nfix bug"));

        agents.stop_chat_run(&session, true);
    }

    #[test]
    fn queued_annotations_and_wire_prompt_persist_and_deliver_to_user_message() {
        use massorca_protocol::methods::chat::{
            ChatAnnotationComment, ChatHistoryParams, ChatItemBody,
        };

        let (agents, workspace, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };
        struct RecordingAdapter {
            encoded: Arc<Mutex<Vec<String>>>,
        }
        impl crate::chat::ChatAdapter for RecordingAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }
            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                format!("{text}\n").into_bytes()
            }
            fn encode_approval(
                &mut self,
                _request_id: &str,
                _answer: &crate::chat::ApprovalAnswer,
            ) -> Option<Vec<u8>> {
                None
            }
            fn forget_request(&mut self, _request_id: &str) {}
            fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
                None
            }
            fn translate(&mut self, _line: &str) -> Vec<crate::chat::JournalOp> {
                Vec::new()
            }
        }

        let session = new_id();
        let encoded = Arc::new(Mutex::new(Vec::new()));
        let run = agents.spawn_test_chat_run(
            &session,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
        let row = AgentSessionRow {
            id: session.clone(),
            kind: "claude".to_owned(),
            workspace_id: workspace,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        {
            let mut journals = super::super::lock(&agents.inner.journals);
            let state = crate::chat::journal::JournalState::open(agents.store(), &session).unwrap();
            journals.insert(session.clone(), state);
        }

        let ann = ChatAnnotationComment {
            label: "Modo IA".to_owned(),
            selector: "#modo-ia".to_owned(),
            page_url: "https://example.test".to_owned(),
            page_title: Some("App".to_owned()),
            comment: "Fix spacing".to_owned(),
            preview_png_base64: Some("AQID".to_owned()),
            preview_width: Some(64),
            preview_height: Some(24),
        };
        let queued_ann = agents
            .queue_add_with_wire_reply_and_annotations(
                &session,
                "Fix spacing",
                Some("[Browser Element Annotations]\nFix spacing"),
                None,
                true,
                &[],
                None,
                std::slice::from_ref(&ann),
            )
            .unwrap();
        assert_eq!(queued_ann.text, "Fix spacing");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let history = agents
                .chat_history(&ChatHistoryParams {
                    session: session.clone(),
                    before: None,
                    limit: None,
                })
                .unwrap();
            if let Some(found) = history.items.iter().find_map(|item| match &item.body {
                ChatItemBody::UserMessage {
                    text, annotations, ..
                } if text == "Fix spacing" => Some(annotations.clone()),
                _ => None,
            }) {
                assert_eq!(found, vec![ann.clone()]);
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for annotated queued prompt delivery"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        assert_eq!(
            *encoded.lock().unwrap(),
            vec!["[Browser Element Annotations]\nFix spacing".to_owned()]
        );

        // Also verify oversized annotation preview (> 256 KiB) is refused before inserting into queue.
        let oversized = ChatAnnotationComment {
            preview_png_base64: Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                vec![1u8; massorca_protocol::methods::chat::MAX_ANNOTATION_PREVIEW_BYTES + 1],
            )),
            ..ann
        };
        let err = agents
            .queue_add_with_wire_reply_and_annotations(
                &session,
                "Too large",
                None,
                None,
                true,
                &[],
                None,
                &[oversized],
            )
            .unwrap_err();
        assert_eq!(err.code, codes::REQUEST_INVALID_PARAMS);

        agents.stop_chat_run(&session, true);
    }

    #[test]
    fn closed_swarm_wakeups_are_purged_and_discarded_at_delivery() {
        use massorca_core_store::{
            AgentSessionRow, RunMode, WorkspaceSwarmMemberRow, WorkspaceSwarmMissionRow,
        };

        let (agents, workspace_id, _profile) = service();
        let session = new_id();
        agents
            .store()
            .insert_agent_session(&AgentSessionRow {
                id: session.clone(),
                kind: "claude".to_owned(),
                workspace_id: workspace_id.clone(),
                parent_id: None,
                title: None,
                read_only: false,
                agent_ref: None,
                terminal_id: None,
                request_id: None,
                created_at: now_ms(),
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
            })
            .unwrap();

        let mission = WorkspaceSwarmMissionRow {
            id: "m-purge".to_owned(),
            workspace_id: workspace_id.clone(),
            coordinator_session_id: session.clone(),
            title: "Swarm".to_owned(),
            goal: "Purge test".to_owned(),
            status: "active".to_owned(),
            created_at_ms: 10,
            updated_at_ms: 10,
            closed_at_ms: None,
        };
        agents
            .store()
            .init_workspace_swarm_mission(
                &mission,
                &WorkspaceSwarmMemberRow {
                    id: "mc".to_owned(),
                    mission_id: mission.id.clone(),
                    name: "coordinator".to_owned(),
                    role: "coordinator".to_owned(),
                    session_id: Some(session.clone()),
                    kind: Some("fakechat".to_owned()),
                    model: None,
                    effort: None,
                    task_title: None,
                    state: "working".to_owned(),
                    created_at_ms: 10,
                    updated_at_ms: 10,
                },
                &WorkspaceSwarmMemberRow {
                    id: "mm".to_owned(),
                    mission_id: mission.id.clone(),
                    name: "monitor".to_owned(),
                    role: "monitor".to_owned(),
                    session_id: None,
                    kind: None,
                    model: None,
                    effort: None,
                    task_title: None,
                    state: "awake".to_owned(),
                    created_at_ms: 11,
                    updated_at_ms: 11,
                },
            )
            .unwrap();

        let wakeup = agents
            .queue_internal_prompt(&session, "[Swarm Board #1] worker-1 [done]", None)
            .unwrap();
        let user_prompt = agents
            .queue_add(&session, "user follow-up", None, false)
            .unwrap();

        // Purging removes only the Swarm Board wakeup and preserves the user prompt.
        assert_eq!(agents.purge_swarm_wakeups(&session).unwrap(), 1);
        let remaining = agents.queue_list(&session).unwrap().items;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, user_prompt.id);
        agents
            .store()
            .delete_queued_prompt(&user_prompt.id)
            .unwrap();

        // If a Swarm Board wakeup arrives while the mission is closed, prepare_drain discards it.
        let late = agents
            .queue_internal_prompt(&session, "[Swarm Board #2] late notice", None)
            .unwrap();
        assert_ne!(late.id, wakeup.id);
        agents
            .store()
            .update_workspace_swarm_mission_status(&mission.id, "closed", None, 20, Some(20))
            .unwrap();

        let resolved = super::ResolvedFiles {
            item: late.id.clone(),
            attachments_json: "[]".to_owned(),
            workspace_id: workspace_id.clone(),
            files: Ok(Vec::new()),
        };
        let mut stale = false;
        assert!(
            agents
                .prepare_drain_with(&session, &resolved, &mut stale)
                .is_none()
        );
        assert!(
            stale,
            "closed swarm wakeup should be discarded and marked stale"
        );
        assert!(
            agents
                .store()
                .get_queued_prompt(&late.id)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn internal_swarm_wakeups_are_hidden_from_queue_list_and_coalesce_while_waiting() {
        let (agents, workspace_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let session = new_id();
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session.clone(),
                    kind: "claude".to_owned(),
                    workspace_id,
                    parent_id: None,
                    title: Some("Swarm queue".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
                    exit: None,
                    activity: Some(massorca_core_store::StoredActivity {
                        state: "working".to_owned(),
                        outcome: None,
                        source: "hook".to_owned(),
                        at: now_ms(),
                        seen_at: None,
                    }),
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
                &massorca_core_store::SessionOrigin::default(),
                Some("run-swarm-q"),
                false,
            )
            .unwrap();

        let w1 = agents
            .queue_internal_prompt(&session, "[Swarm Board #1] worker-1 [done]", Some("req-1"))
            .unwrap();
        let w2 = agents
            .queue_internal_prompt(&session, "[Swarm Board #2] worker-2 [done]", Some("req-2"))
            .unwrap();
        assert_eq!(
            w1.id, w2.id,
            "waiting swarm wakeups should coalesce into one row"
        );

        // User-visible queue_list hides internal swarm wakeups while keeping user prompts visible.
        assert!(agents.queue_list(&session).unwrap().items.is_empty());
        let user = agents
            .queue_add(&session, "user prompt stays visible", None, false)
            .unwrap();
        let visible = agents.queue_list(&session).unwrap().items;
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, user.id);

        // The underlying store holds the coalesced wakeup ahead of the user prompt for delivery.
        let stored = agents.store().list_queued_prompts(&session).unwrap();
        assert_eq!(stored.len(), 2);
        assert!(stored[0].internal);
        assert!(stored[0].text.contains("[Swarm Board #1]"));
        assert!(stored[0].text.contains("[Swarm Board #2]"));
        assert!(!stored[1].internal);
    }

    #[test]
    fn queue_list_hides_all_internal_items_and_coalesces_waiting_child_notices() {
        let (agents, workspace_id, _profile) = service();
        let session = new_id();
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session.clone(),
                    kind: "claude".to_owned(),
                    workspace_id,
                    parent_id: None,
                    title: Some("Child queue".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
                    exit: None,
                    activity: Some(massorca_core_store::StoredActivity {
                        state: "working".to_owned(),
                        outcome: None,
                        source: "hook".to_owned(),
                        at: now_ms(),
                        seen_at: None,
                    }),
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
                &massorca_core_store::SessionOrigin::default(),
                Some("run-child-q"),
                false,
            )
            .unwrap();

        // Arbitrary internal prompts (not just Swarm Board wakeups) are hidden from queue_list.
        let generic_internal = agents
            .queue_internal_prompt(&session, "Internal background reminder", None)
            .unwrap();

        // Multiple child completion notices coalesce into one waiting internal row without hitting MAX_QUEUED_PROMPTS.
        let first_notice = agents
            .queue_internal_prompt(
                &session,
                "MassOrca: child session child-0 finished: done. Read its result with massorca agent status child-0 --json, or bring it back with massorca agent bring-back child-0.",
                None,
            )
            .unwrap();
        assert_ne!(first_notice.id, generic_internal.id);
        for index in 1..=(MAX_QUEUED_PROMPTS + 5) {
            let text = format!(
                "MassOrca: child session child-{index} finished: done. Read its result with massorca agent status child-{index} --json, or bring it back with massorca agent bring-back child-{index}."
            );
            let next = agents.queue_internal_prompt(&session, &text, None).unwrap();
            assert_eq!(
                next.id, first_notice.id,
                "waiting child notices must coalesce into one row"
            );
        }

        let user = agents
            .queue_add(&session, "user prompt stays visible", None, false)
            .unwrap();

        let visible = agents.queue_list(&session).unwrap().items;
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, user.id);

        let stored = agents.store().list_queued_prompts(&session).unwrap();
        assert_eq!(stored.len(), 3, "{stored:?}");
        assert!(stored[0].internal);
        assert_eq!(stored[0].text, "Internal background reminder");
        assert!(stored[1].internal);
        assert!(stored[1].text.contains("child-0"));
        assert!(stored[1].text.contains("child-1"));
        assert!(!stored[2].internal);
    }

    #[test]
    fn internal_child_notice_delivers_via_drain_without_user_message_in_journal() {
        use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody};
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct RecordingAdapter {
            encoded: Arc<Mutex<Vec<String>>>,
        }

        impl crate::chat::ChatAdapter for RecordingAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                format!("{text}\n").into_bytes()
            }

            fn encode_approval(
                &mut self,
                _request_id: &str,
                _answer: &crate::chat::ApprovalAnswer,
            ) -> Option<Vec<u8>> {
                None
            }

            fn forget_request(&mut self, _request_id: &str) {}

            fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
                None
            }

            fn translate(&mut self, _line: &str) -> Vec<crate::chat::JournalOp> {
                Vec::new()
            }
        }

        let (agents, workspace, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        let session = new_id();
        let encoded = Arc::new(Mutex::new(Vec::new()));
        let run = agents.spawn_test_chat_run(
            &session,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
        let row = AgentSessionRow {
            id: session.clone(),
            kind: "claude".to_owned(),
            workspace_id: workspace,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: None,
            request_id: None,
            created_at: now_ms(),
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
        };
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        {
            let mut journals = super::super::lock(&agents.inner.journals);
            let state = crate::chat::journal::JournalState::open(agents.store(), &session).unwrap();
            journals.insert(session.clone(), state);
        }

        let notice = "MassOrca: child session c-1 finished: done. Read its result with massorca agent status c-1 --json, or bring it back with massorca agent bring-back c-1.";
        agents
            .queue_internal_prompt(&session, notice, None)
            .unwrap();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if encoded.lock().unwrap().iter().any(|line| line == notice)
                && agents
                    .store()
                    .list_queued_prompts(&session)
                    .unwrap()
                    .is_empty()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for internal child notice delivery"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        assert!(agents.queue_list(&session).unwrap().items.is_empty());
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !history
                .items
                .iter()
                .any(|item| matches!(item.body, ChatItemBody::UserMessage { .. })),
            "internal child notice must never insert a UserMessage into parent journal: {:?}",
            history.items
        );
        assert!(
            history.items.iter().any(|item| matches!(
                &item.body,
                ChatItemBody::Turn(turn) if turn.user_item.is_none()
            )),
            "internal child notice must open an internal turn: {:?}",
            history.items
        );

        agents.stop_chat_run(&session, true);
    }

    #[test]
    fn teamwork_internal_prompts_coalesce_purge_and_respect_closed_run_guard() {
        use massorca_core_store::{OrchestrationChange, OrchestrationRunRow};

        let (agents, workspace_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let session = new_id();
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session.clone(),
                    kind: "claude".to_owned(),
                    workspace_id: workspace_id.clone(),
                    parent_id: None,
                    title: Some("Teamwork orchestrator".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
                    exit: None,
                    activity: Some(massorca_core_store::StoredActivity {
                        state: "working".to_owned(),
                        outcome: None,
                        source: "output".to_owned(),
                        at: now_ms(),
                        seen_at: None,
                    }),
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
                &massorca_core_store::SessionOrigin::default(),
                Some("run-tw-q"),
                false,
            )
            .unwrap();

        let run_id = new_id();
        agents
            .store()
            .apply_orchestration_change(
                "req-create-run",
                "orchestration.run.create",
                "hash-create-run",
                OrchestrationChange::CreateRun {
                    run: OrchestrationRunRow::manual(
                        run_id.clone(),
                        "Teamwork run",
                        None,
                        Some(workspace_id.clone()),
                        now_ms(),
                    ),
                    terminal: None,
                    session_id: Some(session.clone()),
                },
                now_ms(),
            )
            .unwrap();

        // 1. Waiting `[Teamwork ` wakeups coalesce into one internal row, hidden from queue_list.
        let t1 = agents
            .queue_internal_prompt(
                &session,
                "[Teamwork worker_done (completed) for run r1]: task-1 done",
                Some("tw-1"),
            )
            .unwrap();
        let t2 = agents
            .queue_internal_prompt(
                &session,
                "[Teamwork worker_done (completed) for run r1]: task-2 done",
                Some("tw-2"),
            )
            .unwrap();
        assert_eq!(
            t1.id, t2.id,
            "waiting [Teamwork wakeups should coalesce into one row"
        );
        let user = agents
            .queue_add(&session, "user follow-up stays", None, false)
            .unwrap();
        let visible = agents.queue_list(&session).unwrap().items;
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].id, user.id);

        let stored = agents.store().list_queued_prompts(&session).unwrap();
        assert_eq!(stored.len(), 2);
        assert!(stored[0].text.contains("task-1 done"));
        assert!(stored[0].text.contains("task-2 done"));

        // 2. Purge on interrupt/close removes `[Teamwork ` wakeups while keeping user prompts.
        assert_eq!(agents.purge_swarm_wakeups(&session).unwrap(), 1);
        let remaining = agents.store().list_queued_prompts(&session).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, user.id);
        agents.store().delete_queued_prompt(&user.id).unwrap();

        // 3. Closed Teamwork run guard discards queued `[Teamwork ` wakeups on drain and send_now.
        let late = agents
            .queue_internal_prompt(
                &session,
                "[Teamwork stall alert for run r1]: late alert",
                None,
            )
            .unwrap();
        agents
            .store()
            .apply_orchestration_change(
                "req-complete-run",
                "orchestration.run.phase",
                "hash-complete-run",
                OrchestrationChange::UpdateRunPhase {
                    run_id: run_id.clone(),
                    phase: "completed".to_owned(),
                    pause_reason: None,
                    clear_pause_reason: false,
                    integration_branch: None,
                    integration_workspace_id: None,
                },
                now_ms(),
            )
            .unwrap();

        let resolved = super::ResolvedFiles {
            item: late.id.clone(),
            attachments_json: "[]".to_owned(),
            workspace_id: workspace_id.clone(),
            files: Ok(Vec::new()),
        };
        let mut stale = false;
        assert!(
            agents
                .prepare_drain_with(&session, &resolved, &mut stale)
                .is_none()
        );
        assert!(
            stale,
            "closed Teamwork wakeup must be discarded and marked stale"
        );
        assert!(
            agents
                .store()
                .get_queued_prompt(&late.id)
                .unwrap()
                .is_none()
        );

        let late_send_now = agents
            .store()
            .insert_queued_prompt(&massorca_core_store::NewQueuedPrompt {
                id: new_id(),
                session_id: session.clone(),
                text: "[Teamwork ask gate g1 on run r1]: late gate".to_owned(),
                request_id: None,
                at: now_ms(),
                host_admin: true,
                attachments_json: "[]".to_owned(),
                reply_to_json: None,
                wire_text: None,
                internal: true,
                annotations_json: None,
            })
            .unwrap();
        let err = agents.queue_send_now(&late_send_now.id).unwrap_err();
        assert_eq!(err.code, codes::REQUEST_INVALID_PARAMS);
        assert!(err.message.contains("teamwork run is already closed"));
        assert!(
            agents
                .store()
                .get_queued_prompt(&late_send_now.id)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn wake_internal_live_or_queue_routes_live_when_working_and_queues_when_idle() {
        use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody};
        use std::sync::{Arc, Mutex};

        struct LiveCapableAdapter {
            encoded: Arc<Mutex<Vec<String>>>,
            supports_live: bool,
        }

        impl crate::chat::ChatAdapter for LiveCapableAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                format!("{text}\n").into_bytes()
            }

            fn encode_approval(
                &mut self,
                _request_id: &str,
                _answer: &crate::chat::ApprovalAnswer,
            ) -> Option<Vec<u8>> {
                None
            }

            fn forget_request(&mut self, _request_id: &str) {}

            fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
                Some(b"interrupt\n".to_vec())
            }

            fn live_input(&self) -> bool {
                self.supports_live
            }

            fn translate(&mut self, _line: &str) -> Vec<crate::chat::JournalOp> {
                Vec::new()
            }
        }

        let (agents, workspace_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();

        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("powershell.exe"),
                vec![
                    "-NoProfile".to_owned(),
                    "-Command".to_owned(),
                    "while ($null -ne [Console]::In.ReadLine()) {}".to_owned(),
                ],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        // Session A: chat session whose adapter supports live_input.
        let session_live = new_id();
        let encoded_live = Arc::new(Mutex::new(Vec::new()));
        let run_live = agents.spawn_test_chat_run(
            &session_live,
            program.clone(),
            args.clone(),
            std::path::PathBuf::from(&workspace_path),
            Box::new(LiveCapableAdapter {
                encoded: Arc::clone(&encoded_live),
                supports_live: true,
            }),
        );
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session_live.clone(),
                    kind: "codex".to_owned(),
                    workspace_id: workspace_id.clone(),
                    parent_id: None,
                    title: Some("Live worker".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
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
                &massorca_core_store::SessionOrigin::default(),
                Some(&run_live.run_id),
                false,
            )
            .unwrap();
        {
            let mut journals = super::super::lock(&agents.inner.journals);
            let state =
                crate::chat::journal::JournalState::open(agents.store(), &session_live).unwrap();
            journals.insert(session_live.clone(), state);
        }

        // 1. While idle (`in_turn == false`), wake_internal_live_or_queue routes through the internal queue.
        let idle_msg = "[Teamwork message for run r1]: start when ready";
        let first = agents
            .wake_internal_live_or_queue(&session_live, idle_msg, Some("wake-idle"))
            .unwrap();
        assert!(
            matches!(first, super::InternalWakeDelivery::Queued(_)),
            "idle chat session must route through internal queue, got {first:?}"
        );

        // Wait for the drain thread to deliver `idle_msg` and put the session into an active turn.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if run_live.is_working()
                && encoded_live
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|line| line == idle_msg)
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for idle internal wake to start turn"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // 2. While actively executing a turn (`in_turn == true`) with `live_input == true`, delivers live!
        let live_msg = "[Teamwork message for run r1]: mid-turn steer";
        let second = agents
            .wake_internal_live_or_queue(&session_live, live_msg, Some("wake-live"))
            .unwrap();
        assert!(
            matches!(second, super::InternalWakeDelivery::LiveInput { bytes } if bytes > 0),
            "working chat session with live_input must deliver live, got {second:?}"
        );
        assert!(
            encoded_live
                .lock()
                .unwrap()
                .iter()
                .any(|line| line == live_msg),
            "live_msg must be encoded directly onto the chat pipe"
        );
        assert!(
            agents
                .store()
                .list_queued_prompts(&session_live)
                .unwrap()
                .is_empty(),
            "live delivery must not leave a queued prompt row"
        );
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session_live.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !history
                .items
                .iter()
                .any(|item| matches!(item.body, ChatItemBody::UserMessage { .. })),
            "internal live wake must never write a visible UserMessage"
        );

        // 3. Session B: working chat session whose adapter has `live_input == false` falls back to queue.
        let session_no_live = new_id();
        let encoded_no_live = Arc::new(Mutex::new(Vec::new()));
        let run_no_live = agents.spawn_test_chat_run(
            &session_no_live,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(LiveCapableAdapter {
                encoded: Arc::clone(&encoded_no_live),
                supports_live: false,
            }),
        );
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session_no_live.clone(),
                    kind: "antigravity".to_owned(),
                    workspace_id,
                    parent_id: None,
                    title: Some("No-live worker".to_owned()),
                    read_only: false,
                    agent_ref: None,
                    terminal_id: None,
                    request_id: None,
                    created_at: now_ms(),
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
                &massorca_core_store::SessionOrigin::default(),
                Some(&run_no_live.run_id),
                false,
            )
            .unwrap();
        {
            let mut journals = super::super::lock(&agents.inner.journals);
            let state =
                crate::chat::journal::JournalState::open(agents.store(), &session_no_live).unwrap();
            journals.insert(session_no_live.clone(), state);
        }

        agents
            .prompt(&session_no_live, "initial turn", false)
            .unwrap();
        assert!(run_no_live.is_working());
        let fallback_msg = "[Teamwork message for run r1]: wait for next turn";
        let fallback = agents
            .wake_internal_live_or_queue(&session_no_live, fallback_msg, None)
            .unwrap();
        assert!(
            matches!(fallback, super::InternalWakeDelivery::Queued(_)),
            "working chat without live_input must fall back to internal queue, got {fallback:?}"
        );
        let queued = agents
            .store()
            .list_queued_prompts(&session_no_live)
            .unwrap();
        assert_eq!(queued.len(), 1);
        assert!(queued[0].internal);
        assert_eq!(queued[0].text, fallback_msg);

        // Interrupting purges the queued `[Teamwork ` prompt.
        let interrupted = agents.chat_interrupt(&session_no_live).unwrap();
        assert!(interrupted.interrupted);
        assert!(
            agents
                .store()
                .list_queued_prompts(&session_no_live)
                .unwrap()
                .is_empty(),
            "chat_interrupt must purge queued [Teamwork internal prompts"
        );

        agents.stop_chat_run(&session_live, true);
        agents.stop_chat_run(&session_no_live, true);
    }
}
