//! Chat runs of agent sessions (decision 0101): the start of a session whose run is a structured CLI over pipes, the
//! lines it writes into its journal, its end, and the journal reads the chat stream and history serve.
//!
//! A chat run shares the session's rules with a terminal run: the same start checks, the same exit path
//! ([`Agents::record_run_exit`]: the exit, the interrupted rule and one announcement), and the same stop. What differs
//! is the process (no terminal: [`crate::chat::pipe`]) and where its output goes (the journal).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use massorca_core_store::{
    AgentSessionRow, RunExit, RunExitReason, RunMode, StoreError, StoredActivity, now_ms,
};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    Activity, AgentSession, AgentStartParams, Execution, PromptReceipt, ReceiptKind,
};
use massorca_protocol::methods::chat::{
    ApprovalDecision, ApprovalScope, ApprovalState, ChatAnnotationComment,
    ChatApprovalAnswerParams, ChatCursor, ChatEvent, ChatHistoryPage, ChatHistoryParams,
    ChatInterrupted, ChatItem, ChatItemBody, ChatSnapshot, DEFAULT_PAGE_ITEMS, KindChat,
    MAX_PAGE_ITEMS, NoticeLevel, RunType, TurnState,
};
use massorca_protocol::methods::terminals::TerminalState;

use super::{
    AgentError, Agents, Change, LiveRuns, RunRef, activity_of, gone, lock, not_live, running,
    write_files,
};
use crate::attachments::{self, Attachment};
use crate::chat::adapter::PromptImage;
use crate::chat::journal::{self, ChatActivity, JournalState, JournalWriter};
use crate::chat::pipe::{self, Line, PipeSpec};
use crate::chat::recorded_writes;
use crate::chat::{
    AntigravityAdapter, ApprovalAnswer, ChatAdapter, ChatChanged, ClaudeAdapter, CodexAdapter,
    GentleShellAdapter, JournalOp, KILL_GRACE, antigravity, approval_key, claude, codex,
    gentle_shell,
};
use crate::kind::{KindDecl, PermissionModeDecl};
use crate::launch::LaunchPlan;
use crate::provided_env::SecretGrant;

/// How a start runs its program.
pub(crate) enum RunStart {
    Terminal,
    Chat(Box<dyn ChatAdapter>),
}

/// What a start started: a terminal's id, or a chat run.
pub(super) enum Started {
    Terminal(String),
    Chat(Arc<ChatRun>),
}

/// Outcome of trying to switch a live chat session's permission mode.
pub(super) enum ChatModeSwitch {
    Sent,
    NeedsRelaunch,
}

/// A live chat run of a session.
pub(crate) struct ChatRun {
    /// Names the run in the session row, as a terminal id names a terminal run (decision 0058).
    pub(crate) run_id: String,
    /// Run identity token (0055, decision 0191), kept in memory while the run is live.
    pub(crate) token: String,
    pipe: Arc<pipe::PipeRun>,
    adapter: Mutex<Box<dyn ChatAdapter>>,
    /// A queued prompt is being sent (decision 0084).
    pub(crate) delivering: AtomicBool,
    /// Whether the current (or newest) turn has completed (`Done`), updated in `change_journal` so `unfinished()`
    /// can read it under `status` without taking `journals`.
    pub(crate) finished: AtomicBool,
    /// Whether this chat run is actively executing a turn right now (`false` for idle/resumed sessions waiting
    /// for input, `true` while a turn is actively running, `false` when the turn ends, waits for approval, is
    /// interrupted, or exits).
    pub(crate) in_turn: AtomicBool,
    /// Whether the session's parent explicitly stopped or interrupted this chat run, suppressing spurious notices.
    pub(crate) stopped_by_parent: AtomicBool,
    /// Epoch milliseconds when this chat run last emitted journal output (used by Teamwork stall watchdogs).
    pub(crate) last_output_at_ms: AtomicI64,
    /// How the run's kind names an attached file, `{path}` for its path (decision 0172).
    mention: Option<String>,
    /// Mode held before an in-flight live switch, restored if the CLI refuses the switch.
    previous_mode: Mutex<Option<RunMode>>,
    /// Whether the run's dialect takes a message mid-turn without stopping the turn (decision 0263), read from its
    /// adapter when the run starts.
    pub(crate) live_input: bool,
}

impl ChatRun {
    pub(super) fn is_live(&self) -> bool {
        !self.pipe.has_exited()
    }

    /// Whether this chat run is live and actively executing a turn (not an idle/resumed chat waiting for input).
    pub(super) fn is_working(&self) -> bool {
        self.is_live() && self.in_turn.load(Ordering::SeqCst)
    }
}

/// Everything [`Agents::spawn_chat_run`] needs to start a live chat process.
pub(super) struct ChatLaunch<'a> {
    pub(super) session: &'a str,
    pub(super) token: String,
    pub(super) plan: LaunchPlan,
    pub(super) workspace_id: &'a str,
    pub(super) cwd: &'a str,
    pub(super) adapter: Box<dyn ChatAdapter>,
    pub(super) mention: Option<String>,
}

/// The first events of a chat stream, and the journal position they bring the client to.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatOpened {
    /// The session's full id.
    pub session: String,
    pub events: Vec<ChatEvent>,
    /// The cursor after the events: batches at or before it are already covered.
    pub cursor: ChatCursor,
}

fn not_chat(session: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_NOT_CHAT,
        format!("session {session} does not run as a chat"),
    )
}

fn page_limit(limit: Option<u32>) -> u32 {
    limit.unwrap_or(DEFAULT_PAGE_ITEMS).clamp(1, MAX_PAGE_ITEMS)
}

/// `agent.chat_unsupported` for `decl`, with its chat support as `data` when it declares one (decision 0101, D1).
fn chat_unsupported(decl: &KindDecl, chat: Option<&KindChat>) -> AgentError {
    let why = match chat {
        None => "it declares no chat support".to_owned(),
        Some(chat) => match (chat.version.as_deref(), chat.range.as_deref()) {
            (Some(version), Some(range)) => {
                format!("its CLI version {version} is outside the supported range {range}")
            }
            (None, _)
                if chat.reason
                    == Some(
                        massorca_protocol::methods::chat::ChatUnsupportedReason::NotDetected,
                    ) =>
            {
                "its program was not found".to_owned()
            }
            _ => "its CLI version could not be read".to_owned(),
        },
    };
    let mut error = AgentError::new(
        codes::AGENT_CHAT_UNSUPPORTED,
        format!(
            "kind {} cannot run as a chat: {why}; start it in a terminal instead",
            decl.id
        ),
    );
    error.data = chat.and_then(|chat| serde_json::to_value(chat).ok());
    error
}

fn invalid(message: impl Into<String>) -> AgentError {
    AgentError::new(codes::REQUEST_INVALID_PARAMS, message)
}

fn settled(session: &str, request_id: &str) -> AgentError {
    AgentError::new(
        codes::AGENT_APPROVAL_SETTLED,
        format!("the permission request {request_id} of session {session} is no longer pending"),
    )
}

/// Derives `(MASSORCA_HOME, MASSORCA_PROFILE)` from a `Profile::dir()` path (`<home>/profiles/<name>`).
fn profile_env_from_dir(profile_dir: &Path) -> Option<(String, String)> {
    let profile = profile_dir.file_name()?.to_str()?.to_owned();
    let profiles_dir = profile_dir.parent()?;
    if profiles_dir.file_name()?.to_str()? != "profiles" {
        return None;
    }
    let home = profiles_dir.parent()?;
    if home.as_os_str().is_empty() {
        return None;
    }
    Some((home.to_string_lossy().into_owned(), profile))
}

/// Injects `MASSORCA_HOME` and `MASSORCA_PROFILE` derived from `profile_dir` into a chat `PipeSpec`,
/// overwriting any case-insensitive match and ensuring `remove_env` never strips them.
fn inject_profile_env(
    profile_dir: &Path,
    env: &mut Vec<(String, massorca_core_terminal::EnvValue)>,
    remove_env: &mut Vec<String>,
) {
    let Some((home, profile)) = profile_env_from_dir(profile_dir) else {
        return;
    };
    for (key, value) in [("MASSORCA_HOME", home), ("MASSORCA_PROFILE", profile)] {
        remove_env.retain(|stripped| !stripped.eq_ignore_ascii_case(key));
        env.retain(|(existing_key, _)| !existing_key.eq_ignore_ascii_case(key));
        env.push((key.to_owned(), massorca_core_terminal::EnvValue::new(value)));
    }
}

/// The stored form of a chat session's activity (source `output`: the run's structured output).
fn stored_activity(activity: ChatActivity) -> StoredActivity {
    let (state, outcome) = match activity {
        ChatActivity::Idle => ("idle", None),
        ChatActivity::Working => ("working", None),
        ChatActivity::Waiting => ("waiting", None),
        ChatActivity::Done(outcome) => (
            "done",
            outcome
                .and_then(|outcome| serde_json::to_value(outcome).ok())
                .and_then(|value| value.as_str().map(str::to_owned)),
        ),
    };
    StoredActivity {
        state: state.to_owned(),
        outcome,
        source: "output".to_owned(),
        at: now_ms(),
        seen_at: None,
    }
}

/// `agent.approval_settled` (or `code`) with the approval item as `data`, when it exists.
fn approval_refused(code: &'static str, message: String, item: Option<&ChatItem>) -> AgentError {
    let mut error = AgentError::new(code, message);
    error.data = item.and_then(|item| serde_json::to_value(item).ok());
    error
}

impl Agents {
    /// Starts a session whose run is a chat with `adapter` (decision 0101): the start checks of [`Agents::start`], then
    /// the program with piped standard streams, its output read into the session's journal, and `params.prompt`, if
    /// any, sent as its first message. `cols`, `rows` and `args` are the caller's to refuse; they are ignored here.
    pub fn start_chat(
        &self,
        params: AgentStartParams,
        grant: SecretGrant,
        adapter: Box<dyn ChatAdapter>,
    ) -> Result<AgentSession, AgentError> {
        self.start_session_as(params, None, grant, RunStart::Chat(adapter), None)
    }

    /// `agent.chat.start` (decision 0101, D1): a session of `params.kind` whose run is a chat, with the adapter its
    /// `chat` block names. A kind without one, or whose CLI's probed version is outside its range, is refused with
    /// `agent.chat_unsupported`, whose data is the kind's chat support; the caller then offers a terminal start.
    pub fn start_chat_session(
        &self,
        params: AgentStartParams,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        self.start_chat_session_with_attachments(params, &[], grant)
    }

    /// [`Self::start_chat_session`] with workspace-relative `attachments` on the first prompt.
    pub fn start_chat_session_with_attachments(
        &self,
        params: AgentStartParams,
        attachments: &[String],
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        self.start_chat_session_as_with_attachments(params, None, attachments, grant)
    }

    /// Starts a chat session, optionally delegated from `parent`. Returns `agent.chat_unsupported` when the kind
    /// declares no chat support or its CLI version is unsupported.
    pub(super) fn start_chat_session_as(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        self.start_chat_session_as_with_attachments(params, parent, &[], grant)
    }

    fn start_chat_session_as_with_attachments(
        &self,
        params: AgentStartParams,
        parent: Option<&AgentSessionRow>,
        attachments: &[String],
        grant: SecretGrant,
    ) -> Result<AgentSession, AgentError> {
        let (decl, program) = self.startable_kind(&params.kind)?;
        if decl.chat.is_some() {
            // No gate is held yet, so pending version and help probes are waited for.
            let _ = crate::instructions::help_output(&decl, &program);
        }
        let adapter = chat_adapter_for(self, &decl, &program, true)?;
        self.start_session_as_with_attachments(
            params,
            parent,
            grant,
            RunStart::Chat(adapter),
            None,
            attachments,
        )
    }

    /// Writes a run's files and starts its program with piped standard streams in the workspace root. The run is
    /// registered at once, and reads no output until [`Self::begin_chat`] or [`Self::abandon_chat_run`].
    pub(super) fn spawn_chat_run(
        &self,
        launch: ChatLaunch<'_>,
    ) -> Result<Arc<ChatRun>, AgentError> {
        let ChatLaunch {
            session,
            token,
            plan,
            workspace_id,
            cwd,
            mut adapter,
            mention,
        } = launch;
        if !plan.files.is_empty() {
            crate::credentials::create_agents_dir(self.profile_dir())?;
        }
        write_files(&plan.files)?;
        let mut env: Vec<_> = plan.env.into_iter().collect();
        env.push((
            "MASSORCA_WORKSPACE_ID".to_owned(),
            massorca_core_terminal::EnvValue::new(workspace_id.to_owned()),
        ));
        for (key, value) in adapter.launch_env() {
            let val = massorca_core_terminal::EnvValue::new(value);
            if let Some((_, existing)) = env
                .iter_mut()
                .find(|(existing_key, _)| existing_key.eq_ignore_ascii_case(&key))
            {
                *existing = val;
            } else {
                env.push((key, val));
            }
        }
        let mut remove_env = plan.remove_env;
        inject_profile_env(self.profile_dir(), &mut env, &mut remove_env);
        let spec = PipeSpec {
            program: plan.program,
            args: adapter.launch_args(plan.args),
            cwd: cwd.into(),
            env,
            remove_env,
        };
        let run_id = uuid::Uuid::now_v7().to_string();
        let (on_line, on_exit) = {
            let (lines, ends) = (Arc::downgrade(&self.inner), Arc::downgrade(&self.inner));
            let (line_session, end_session) = (session.to_owned(), session.to_owned());
            let (line_run, end_run) = (run_id.clone(), run_id.clone());
            (
                move |line: Line| {
                    if let Some(inner) = lines.upgrade() {
                        Self::owner_of(inner).on_chat_line(&line_session, &line_run, line);
                    }
                },
                move |exit: RunExit| {
                    if let Some(inner) = ends.upgrade() {
                        Self::owner_of(inner).on_chat_exit(&end_session, &end_run, exit);
                    }
                },
            )
        };
        let pipe = pipe::spawn(&spec, on_line, on_exit)?;
        let _ = super::record_session_token(
            &crate::paths::run_dir(self.profile_dir(), session),
            &token,
        );
        let live_input = adapter.live_input();
        let run = Arc::new(ChatRun {
            run_id,
            token,
            pipe,
            live_input,
            adapter: Mutex::new(adapter),
            delivering: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            in_turn: AtomicBool::new(false),
            stopped_by_parent: AtomicBool::new(false),
            last_output_at_ms: AtomicI64::new(now_ms()),
            mention,
            previous_mode: Mutex::new(None),
        });
        lock(&self.inner.chat_runs).insert(session.to_owned(), Arc::clone(&run));
        Ok(run)
    }

    /// Opens the journal of a started chat session, lets its output in, and sends its first message.
    /// `prompt` is recorded in the journal (`UserMessage`) while `wire_prompt`, when given, is what is encoded onto stdin.
    pub(super) fn begin_chat(
        &self,
        session: &str,
        run: &ChatRun,
        prompt: Option<&str>,
        wire_prompt: Option<&str>,
    ) -> Result<(), AgentError> {
        self.begin_chat_with_attachments(session, run, prompt, wire_prompt, &[])
    }

    /// [`Self::begin_chat`] with validated workspace `files` attached to the opening prompt.
    pub(super) fn begin_chat_with_attachments(
        &self,
        session: &str,
        run: &ChatRun,
        prompt: Option<&str>,
        wire_prompt: Option<&str>,
        files: &[Attachment],
    ) -> Result<(), AgentError> {
        let opened = JournalState::open(self.store(), session).map(|state| {
            // A change applied meanwhile opened the same journal; its writer state stays.
            lock(&self.inner.journals)
                .entry(session.to_owned())
                .or_insert(state);
        });
        // The output is let in either way; on an error the caller ends the run.
        run.pipe.release();
        opened?;
        if crate::chat::injected_failure("begin") {
            return Err(AgentError::new(
                codes::INTERNAL,
                format!("the chat start of session {session} failed on purpose (test)"),
            ));
        }
        // A dialect's handshake goes before any prompt (decision 0173).
        let opening = lock(&run.adapter).opening();
        if !opening.is_empty() {
            run.pipe.write(&opening).map_err(|error| {
                AgentError::new(
                    codes::AGENT_NOT_LIVE,
                    format!("the chat run of session {session} did not take its opening: {error}"),
                )
            })?;
        }
        if let Some(text) = prompt {
            self.send_chat_prompt(
                session,
                run,
                text,
                wire_prompt,
                files,
                true,
                None,
                &[],
                false,
            )?;
        } else if let Some(wire) = wire_prompt {
            self.send_chat_prompt(session, run, wire, None, files, true, None, &[], false)?;
        } else if !files.is_empty() {
            self.send_chat_prompt(session, run, "", None, files, true, None, &[], false)?;
        }
        Ok(())
    }

    /// Ends a chat run whose session could not be recorded: its lines are dropped and its tree is killed.
    pub(super) fn abandon_chat_run(&self, session: &str, run: &ChatRun) {
        run.pipe.discard();
        run.pipe.stop(true, RunExitReason::Killed, KILL_GRACE);
        let mut runs = lock(&self.inner.chat_runs);
        if runs
            .get(session)
            .is_some_and(|live| live.run_id == run.run_id)
        {
            runs.remove(session);
        }
    }

    /// Sends `display_text` (shown in the journal) and optional `wire_override` (sent to the agent CLI) with the `files`
    /// it names to a chat run (decision 0101, D7; decision 0172): while no turn runs and no request waits, it opens a
    /// turn and is written; otherwise it is refused with `agent.busy`, unless `force`, which hands it to the CLI to hold
    /// for its next turn (its turn opens when the running one ends). Returns the bytes written.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_override alongside chat prompt flags"
    )]
    fn send_chat_prompt(
        &self,
        session: &str,
        run: &ChatRun,
        display_text: &str,
        wire_override: Option<&str>,
        files: &[Attachment],
        force: bool,
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[ChatAnnotationComment],
        internal: bool,
    ) -> Result<usize, AgentError> {
        // The journal names every file, images included, so the transcript shows what went with the prompt. The agent
        // reads the kind's own mentions instead, and takes an image as an image block.
        let typed = attachments::with_display_mentions(display_text, files);
        let wire_source = wire_override.unwrap_or(display_text);
        let wire_base = attachments::with_mentions(wire_source, run.mention.as_deref(), files);
        let wire_text = match reply_to {
            Some(reply) if reply.is_excerpt && !reply.preview.trim().is_empty() => {
                format!(
                    "[Quoting {} (ref {}): \"{}\"]\n\n{wire_base}",
                    reply.speaker,
                    reply.item_id,
                    reply.preview.trim()
                )
            }
            Some(reply) => format!(
                "[Replying to {} (ref {})]\n\n{wire_base}",
                reply.speaker, reply.item_id
            ),
            None => wire_base,
        };
        // The mentions may take the text over the prompt limit, as on a terminal run (decision 0172).
        crate::launch::check_prompt(&typed)?;
        crate::launch::check_prompt(&wire_text)?;
        if let Err(error) = ChatAnnotationComment::validate_annotations(annotations) {
            return Err(AgentError::new(codes::REQUEST_INVALID_PARAMS, error));
        }
        // The images are read, and the dialect checked, before the journal takes the prompt: a refusal opens no turn.
        let images = Self::prompt_images(run, files)?;
        let mut refused = false;
        let mut carried = true;
        let mut bytes = Vec::new();
        self.change_journal(session, |writer| {
            if !writer.busy() {
                if internal {
                    writer.start_internal_turn()?;
                } else {
                    writer.start_turn_with_reply_and_annotations(
                        &typed,
                        reply_to.cloned(),
                        annotations.to_vec(),
                    )?;
                }
            } else if force {
                if internal {
                    writer.hold_internal_turn()?;
                } else {
                    // Shown at once; its turn ends with the running one (decision 0101, D7).
                    writer.hold_turn_with_reply_and_annotations(
                        &typed,
                        reply_to.cloned(),
                        annotations.to_vec(),
                    )?;
                }
            } else {
                refused = true;
                return Ok(());
            }
            // Only a prompt the journal took is encoded: an adapter that holds prompts keeps no trace of a refused one.
            let mut adapter = lock(&run.adapter);
            let message = if images.is_empty() {
                Some(adapter.encode_prompt(&wire_text))
            } else {
                adapter.encode_prompt_with_images(&wire_text, &images)
            };
            match message {
                Some(message) => bytes = message,
                None => carried = false,
            }
            Ok(())
        })?;
        if refused {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!(
                    "session {session} is in the middle of a turn or waits for an answer; queue the prompt, or use force"
                ),
            ));
        }
        if !carried {
            return Err(AgentError::new(
                codes::AGENT_ATTACHMENT_UNSUPPORTED,
                "this agent cannot take an image",
            ));
        }
        run.pipe.write(&bytes).map_err(|error| {
            run.in_turn.store(false, Ordering::SeqCst);
            AgentError::new(
                codes::AGENT_NOT_LIVE,
                format!("the chat run of session {session} did not take the message: {error}"),
            )
        })?;
        Ok(bytes.len())
    }

    /// Attempts to deliver an internal wakeup prompt mid-turn via `ChatRun::live_input` when `session` has a live
    /// chat run that is actively executing a turn and supports live input. Returns `Ok(None)` when the session is
    /// not eligible for live mid-turn delivery so the caller can fall back to `queue_internal_prompt`.
    pub(super) fn try_deliver_internal_live_input(
        &self,
        session: &str,
        text: &str,
    ) -> Result<Option<usize>, AgentError> {
        let Some(run) = self.chat_run(session) else {
            return Ok(None);
        };
        if !run.is_working() || !run.live_input || run.delivering.load(Ordering::SeqCst) {
            return Ok(None);
        }
        match self.send_chat_prompt(session, &run, text, None, &[], true, None, &[], true) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if matches!(error.code, codes::AGENT_NOT_LIVE | codes::AGENT_BUSY) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// The images among `files`, read for the message that sends them (decision 0172): each goes as an image block,
    /// read and base64 encoded, after the text. A dialect that cannot carry an image refuses them with
    /// `agent.attachment_unsupported`. Both checks run before the journal takes the prompt: a refusal opens no turn.
    fn prompt_images(run: &ChatRun, files: &[Attachment]) -> Result<Vec<PromptImage>, AgentError> {
        let mut images = Vec::new();
        for file in files {
            if let attachments::Kind::Image { media_type } = file.kind {
                images.push(PromptImage {
                    media_type,
                    data: attachments::image_data(file)?,
                });
            }
        }
        if !images.is_empty() && !lock(&run.adapter).carries_images() {
            return Err(AgentError::new(
                codes::AGENT_ATTACHMENT_UNSUPPORTED,
                "this agent cannot take an image",
            ));
        }
        Ok(images)
    }

    /// `agent.prompt` on a chat session (decision 0101, D7): a stream-json user message, with receipt `sent_to_chat`.
    #[expect(
        clippy::too_many_arguments,
        reason = "carries separate display_text and optional wire_text alongside chat prompt flags"
    )]
    pub(super) fn chat_prompt(
        &self,
        row: &massorca_core_store::AgentSessionRow,
        display_text: &str,
        wire_text: Option<&str>,
        files: &[Attachment],
        force: bool,
        lift_queue_pauses: bool,
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[ChatAnnotationComment],
    ) -> Result<PromptReceipt, AgentError> {
        // A bring-back merging into the workspace holds it, force or not (0055).
        self.refuse_while_merging(&row.workspace_id)?;
        let run = self
            .chat_run(&row.id)
            .filter(|run| !run.pipe.has_exited())
            .ok_or_else(|| not_live(&row.id))?;
        if run.delivering.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AgentError::new(
                codes::AGENT_BUSY,
                format!(
                    "session {} is sending a queued prompt; try again once it is sent",
                    row.id
                ),
            ));
        }
        let bytes = self.send_chat_prompt(
            &row.id,
            &run,
            display_text,
            wire_text,
            files,
            force,
            reply_to,
            annotations,
            false,
        )?;
        if lift_queue_pauses {
            self.lift_pauses(&row.id);
        }
        if self.should_dispatch_prompt_hook(&row.id) {
            let payload = serde_json::json!({ "prompt_bytes": bytes }).to_string();
            self.dispatch_session_hook(
                &row.id,
                crate::extensions::ExtensionHookEvent::PromptSubmit,
                Some(&payload),
            );
        }
        Ok(PromptReceipt {
            receipt: ReceiptKind::SentToChat,
            bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
        })
    }

    /// Sends a queued prompt to a chat session's run (decision 0084): as a prompt is, through the busy gate unless the
    /// person forced it.
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards chat delivery flags alongside internal wakeup visibility"
    )]
    pub(super) fn deliver_chat_text(
        &self,
        session: &str,
        display_text: &str,
        wire_text: Option<&str>,
        files: &[Attachment],
        force: bool,
        reply_to: Option<&massorca_protocol::methods::chat::ChatReplyRef>,
        annotations: &[ChatAnnotationComment],
        internal: bool,
    ) -> Result<(), AgentError> {
        let run = self
            .chat_run(session)
            .filter(|run| !run.pipe.has_exited())
            .ok_or_else(|| not_live(session))?;
        self.send_chat_prompt(
            session,
            &run,
            display_text,
            wire_text,
            files,
            force,
            reply_to,
            annotations,
            internal,
        )
        .map(drop)
    }

    /// Applies `change` to the session's journal and announces the batch it made, under the journal lock. While the
    /// session's run lives, a change of its activity is recorded with the batch, announced, and lets the queue go on.
    fn change_journal(
        &self,
        session: &str,
        change: impl FnOnce(&mut JournalWriter<'_>) -> Result<(), StoreError>,
    ) -> Result<(), AgentError> {
        self.change_journal_inner_with_drain(session, false, true, change)
    }

    /// Applies `change` under the journal lock, optionally finalizing any orphaned running `tool_use` / `subagent`
    /// items into the same emitted `ChatBatch` (used when a chat process exits).
    fn change_journal_inner(
        &self,
        session: &str,
        reconcile_orphans: bool,
        change: impl FnOnce(&mut JournalWriter<'_>) -> Result<(), StoreError>,
    ) -> Result<(), AgentError> {
        self.change_journal_inner_with_drain(session, reconcile_orphans, true, change)
    }

    fn change_journal_inner_with_drain(
        &self,
        session: &str,
        reconcile_orphans: bool,
        allow_drain: bool,
        change: impl FnOnce(&mut JournalWriter<'_>) -> Result<(), StoreError>,
    ) -> Result<(), AgentError> {
        let (applied, activity) = {
            let mut journals = lock(&self.inner.journals);
            if !journals.contains_key(session) {
                let state = JournalState::open(self.store(), session)?;
                journals.insert(session.to_owned(), state);
            }
            let Some(state) = journals.get_mut(session) else {
                return Ok(());
            };
            let mut writer = JournalWriter::new(self.store(), session, state);
            let had_open_turn = writer.open_turn().is_some();
            let applied = change(&mut writer);
            if applied.is_ok() && reconcile_orphans {
                self.finalize_keyed_orphans(session, &mut writer)?;
            }
            let activity = writer.activity_change();
            let result = writer.last_result().map(str::to_owned);
            let mut batch = writer.finish();
            if applied.is_ok() && reconcile_orphans {
                self.finalize_unkeyed_orphans(session, state, &mut batch)?;
            }
            let interrupted_outcome = had_open_turn
                .then(|| {
                    batch.as_ref().and_then(|batch| {
                        batch.updates.iter().rev().find_map(|update| match update {
                            massorca_protocol::methods::chat::ChatUpdate::Item { item } => {
                                match &item.body {
                                    ChatItemBody::Turn(turn)
                                        if turn.state == TurnState::Interrupted =>
                                    {
                                        Some(turn.outcome)
                                    }
                                    _ => None,
                                }
                            }
                            _ => None,
                        })
                    })
                })
                .flatten();
            let chat_run = self.chat_run(session);
            let recorded = activity
                .filter(|_| chat_run.is_some())
                .and_then(|activity| {
                    let newly_finished = match (&chat_run, activity) {
                        (Some(run), ChatActivity::Working) => {
                            run.in_turn.store(true, Ordering::SeqCst);
                            run.finished.store(false, Ordering::SeqCst);
                            run.stopped_by_parent.store(false, Ordering::SeqCst);
                            false
                        }
                        (Some(run), ChatActivity::Waiting) => {
                            run.in_turn.store(false, Ordering::SeqCst);
                            false
                        }
                        (Some(run), ChatActivity::Done(_)) => {
                            run.in_turn.store(false, Ordering::SeqCst);
                            !run.finished.swap(true, Ordering::SeqCst)
                        }
                        (Some(run), ChatActivity::Idle) => {
                            run.in_turn.store(false, Ordering::SeqCst);
                            if interrupted_outcome.is_some() {
                                !run.finished.swap(true, Ordering::SeqCst)
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    self.record_chat_activity(session, activity, result.as_deref())
                        .map(|wire| (activity, newly_finished, interrupted_outcome, wire))
                });
            // What was applied before a failure is announced, so the stream matches the store.
            if let Some(mut batch) = batch {
                if !batch.updates.is_empty()
                    && let Some(ref run) = chat_run
                {
                    run.last_output_at_ms.store(now_ms(), Ordering::Relaxed);
                }
                batch.activity = recorded.as_ref().map(|(_, _, _, wire)| wire.clone());
                self.notify(Change::Chat(Box::new(ChatChanged {
                    session: session.to_owned(),
                    batch,
                })));
            }
            (applied, recorded)
        };
        if let Some((activity, newly_finished, interrupted_outcome, wire)) = activity {
            let mut parent = None;
            let shown = {
                let mut live = lock(&self.inner.status);
                if newly_finished
                    && let Ok(Some(row)) = self.store().get_agent_session(session)
                    && row.parent_id.is_some()
                {
                    if matches!(activity, ChatActivity::Done(_)) {
                        let outcome = super::delegation::turn_outcome(
                            row.activity
                                .as_ref()
                                .and_then(|stored| stored.outcome.as_deref()),
                        );
                        let key = format!("done:{}", wire.at_ms);
                        parent = self.queue_child_notice(&live, &row, &outcome, &key);
                    } else if let Some(turn_outcome) = interrupted_outcome {
                        let outcome = match turn_outcome {
                            Some(massorca_protocol::methods::agents::Outcome::Cancelled) => {
                                "cancelled"
                            }
                            _ => "interrupted",
                        };
                        let key = format!("{outcome}:{}", wire.at_ms);
                        parent = self.queue_child_notice(&live, &row, outcome, &key);
                    }
                }
                self.store()
                    .get_agent_session(session)
                    .ok()
                    .flatten()
                    .and_then(|row| self.view_with(&mut live, row).ok())
            };
            if let Some(shown) = shown {
                self.notify(Change::Updated(Box::new(shown)));
            }
            if let Some(parent) = parent {
                self.drain_parent_later(parent);
            }
            // An idle or done agent takes the head of its queue (decision 0084, D3), unless the caller
            // explicitly suppressed draining (such as a user-initiated Stop) or the turn was interrupted.
            if allow_drain
                && matches!(activity, ChatActivity::Idle | ChatActivity::Done(_))
                && interrupted_outcome.is_none()
            {
                self.drain_queue(session);
            }
        }
        Ok(applied?)
    }

    /// Records a chat session's activity and turn result in its row; returns the activity in wire form.
    fn record_chat_activity(
        &self,
        session: &str,
        activity: ChatActivity,
        result: Option<&str>,
    ) -> Option<Activity> {
        let stored = stored_activity(activity);
        let result = match activity {
            ChatActivity::Done(_) => result,
            ChatActivity::Working | ChatActivity::Waiting | ChatActivity::Idle => None,
        };
        self.store()
            .set_agent_session_status(session, Some(&stored), result, None)
            .ok()?;
        activity_of(&stored)
    }

    /// `agent.chat.approval.answer` (decision 0101, D6): the first answer to a pending request settles its item and is
    /// written to the run; any later one, and one to a cancelled request, is `agent.approval_settled`. `always` is
    /// accepted only for an `allow` of a request that says `can_always`. Returns the item after the answer.
    pub fn chat_answer(&self, params: &ChatApprovalAnswerParams) -> Result<ChatItem, AgentError> {
        let session = self.chat_session(&params.session)?;
        let scope = match (params.decision, params.scope) {
            (_, Some(ApprovalScope::Unknown)) => {
                return Err(invalid("scope must be once or always"));
            }
            (ApprovalDecision::Deny, Some(ApprovalScope::Always)) => {
                return Err(invalid("scope always applies to an allow only"));
            }
            (_, scope) => scope.unwrap_or_default(),
        };
        let run = self.chat_run(&session).filter(|run| !run.pipe.has_exited());
        let request_id = params.request_id.as_str();
        let mut outcome: Result<(ChatItem, Vec<u8>), AgentError> =
            Err(settled(&session, request_id));
        self.change_journal(&session, |writer| {
            // A request the current run never sent is settled as far as an answer goes (`codes::AGENT_APPROVAL_SETTLED`).
            let Some(id) = writer.item_id(&approval_key(request_id)) else {
                return Ok(());
            };
            let Some(item) = writer.item(&id)? else {
                return Ok(());
            };
            let ChatItemBody::Approval(approval) = &item.body else {
                return Ok(());
            };
            if approval.state != ApprovalState::Pending {
                outcome = Err(approval_refused(
                    codes::AGENT_APPROVAL_SETTLED,
                    format!("the permission request {request_id} of session {session} is no longer pending"),
                    Some(&item),
                ));
                return Ok(());
            }
            // The CLI sent the request again since the person saw it: the answer is for another input.
            if params.seq.is_some_and(|seq| seq != item.seq) {
                outcome = Err(approval_refused(
                    codes::AGENT_APPROVAL_CHANGED,
                    format!("the permission request {request_id} of session {session} changed; answer it as it is now"),
                    Some(&item),
                ));
                return Ok(());
            }
            if scope == ApprovalScope::Always && !approval.can_always {
                outcome = Err(invalid(format!(
                    "the permission request {request_id} offers no rules to allow always"
                )));
                return Ok(());
            }
            let Some(run) = &run else {
                outcome = Err(not_live(&session));
                return Ok(());
            };
            let answer = ApprovalAnswer {
                decision: params.decision,
                scope,
                message: params.message.clone(),
            };
            // The adapter no longer holds a request the CLI withdrew: nothing may answer it.
            let Some(bytes) = lock(&run.adapter).encode_approval(request_id, &answer) else {
                return Ok(());
            };
            let (state, scope) = match params.decision {
                ApprovalDecision::Allow => (ApprovalState::Allowed, Some(scope)),
                ApprovalDecision::Deny => (ApprovalState::Denied, None),
            };
            // The answer is recorded first; the adapter forgets the request only once it is.
            if let Some(item) = writer.settle_approval(&id, state, scope)? {
                lock(&run.adapter).forget_request(request_id);
                outcome = Ok((item, bytes));
            }
            Ok(())
        })?;
        let (item, bytes) = outcome?;
        if let Some(run) = run
            && run.pipe.write(&bytes).is_err()
        {
            // The item says what the person answered; the notice says the agent never got it.
            let text = format!(
                "The answer to permission request {request_id} could not be sent to the agent."
            );
            let _ = self.change_journal(&session, |writer| {
                writer.apply(crate::chat::JournalOp::Add {
                    key: None,
                    parent: None,
                    body: ChatItemBody::Notice {
                        level: NoticeLevel::Error,
                        text,
                    },
                })
            });
            return Err(not_live(&session));
        }
        Ok(item)
    }

    /// `agent.chat.interrupt` (decision 0101, D8): the dialect's interrupt is written to the run, and the running turn
    /// ends `interrupted` (its open calls `interrupted`, its pending requests `cancelled`). Any lingering running
    /// background tool calls from earlier turns are also marked `interrupted` so they stop spinning in the UI.
    /// The run and the session stay. With no running turn or background calls, nothing happens and the result says so.
    pub fn chat_interrupt(&self, selector: &str) -> Result<ChatInterrupted, AgentError> {
        let session = self.chat_session(selector)?;
        let not_interrupted = ChatInterrupted {
            interrupted: false,
            turn: None,
        };
        let live_run = self.chat_run(&session).filter(|run| !run.pipe.has_exited());
        if let Some(run) = &live_run
            && self.caller_is_parent_of(&session)
        {
            run.stopped_by_parent.store(true, Ordering::SeqCst);
        }
        let has_running_calls = self
            .collect_orphaned_running_calls(&session)
            .map(|calls| !calls.is_empty())
            .unwrap_or(false);
        if live_run.is_none() && !has_running_calls {
            return Ok(not_interrupted);
        }

        let mut sent_turn: Option<(String, Vec<u8>)> = None;
        let mut sent_background: Option<Vec<u8>> = None;
        let mut interrupted_background = false;
        let mut open_turn_without_interrupt = false;

        self.change_journal_inner_with_drain(&session, false, false, |writer| {
            if let Some(turn) = writer.open_turn() {
                if let Some(run) = &live_run
                    && let Some(bytes) = lock(&run.adapter).encode_interrupt()
                {
                    // The interrupt cancels the messages the CLI holds too, so their turns end with it.
                    writer.end_turn(TurnState::Interrupted, None)?;
                    sent_turn = Some((turn, bytes));
                } else {
                    open_turn_without_interrupt = true;
                }
                return Ok(());
            }
            if has_running_calls {
                interrupted_background = true;
                if let Some(run) = &live_run
                    && let Some(bytes) = lock(&run.adapter).encode_interrupt()
                {
                    sent_background = Some(bytes);
                }
            }
            Ok(())
        })?;

        if (sent_turn.is_some() || interrupted_background) && !open_turn_without_interrupt {
            self.change_journal_inner_with_drain(&session, true, false, |_| Ok(()))?;
        }

        if let Some((turn, bytes)) = sent_turn {
            let Some(run) = live_run else {
                return Err(not_live(&session));
            };
            run.pipe.write(&bytes).map_err(|_| not_live(&session))?;
            let _ = self.purge_swarm_wakeups(&session);
            return Ok(ChatInterrupted {
                interrupted: true,
                turn: Some(turn),
            });
        }
        if interrupted_background {
            if let (Some(run), Some(bytes)) = (live_run, sent_background) {
                let _ = run.pipe.write(&bytes);
            }
            let _ = self.purge_swarm_wakeups(&session);
            return Ok(ChatInterrupted {
                interrupted: true,
                turn: None,
            });
        }
        Ok(not_interrupted)
    }

    /// Switches a live chat session's permission mode via its adapter when the run is still alive
    /// and its dialect supports live mode switching. Returns `Ok(None)` if no live chat run exists
    /// or the adapter returns `None` (falling back to `NextResume`).
    pub(super) fn set_chat_mode(
        &self,
        session: &str,
        mode: &PermissionModeDecl,
        previous: RunMode,
    ) -> Result<Option<ChatModeSwitch>, AgentError> {
        let Some(run) = self.chat_run(session).filter(|run| !run.pipe.has_exited()) else {
            return Ok(None);
        };
        let bytes = {
            let mut adapter = lock(&run.adapter);
            if !adapter.can_switch_mode_live(mode) {
                return Ok(Some(ChatModeSwitch::NeedsRelaunch));
            }
            let Some(bytes) = adapter.encode_set_mode(mode) else {
                return Ok(None);
            };
            bytes
        };
        *lock(&run.previous_mode) = Some(previous);
        if !bytes.is_empty() {
            if let Err(error) = run.pipe.write(&bytes) {
                *lock(&run.previous_mode) = None;
                let _ = error;
                return Err(not_live(session));
            }
        } else if run.pipe.has_exited() {
            *lock(&run.previous_mode) = None;
            return Err(not_live(session));
        }
        Ok(Some(ChatModeSwitch::Sent))
    }

    /// Whether a chat session currently has an open turn in its journal.
    pub(super) fn chat_is_busy(&self, session: &str) -> bool {
        let mut journals = lock(&self.inner.journals);
        if !journals.contains_key(session) {
            let Ok(state) = JournalState::open(self.store(), session) else {
                return false;
            };
            journals.insert(session.to_owned(), state);
        }
        journals
            .get_mut(session)
            .is_some_and(|state| JournalWriter::new(self.store(), session, state).busy())
    }

    /// One line of a chat run's standard output, into the journal through the run's adapter.
    fn on_chat_line(&self, session: &str, run_id: &str, line: Line) {
        let Some(run) = self.chat_run(session).filter(|run| run.run_id == run_id) else {
            return;
        };
        let ops = match line {
            Line::Text(text) => lock(&run.adapter).translate(&text),
            Line::TooLong => vec![JournalOp::Add {
                key: None,
                parent: None,
                body: ChatItemBody::Notice {
                    level: NoticeLevel::Warning,
                    text: "a line from the agent was too long to read and was skipped".to_owned(),
                },
            }],
        };
        let mut sends = Vec::new();
        let mut learned = None;
        let mut learned_options = Vec::new();
        let mut mode_outcomes = Vec::new();
        let applied = self.change_journal(session, |writer| {
            for op in ops {
                match op {
                    JournalOp::Send { bytes } => sends.push(bytes),
                    JournalOp::LearnRef { agent_ref } => learned = Some(agent_ref),
                    JournalOp::LearnOptions {
                        model,
                        effort,
                        overwrite,
                    } => learned_options.push((model, effort, overwrite)),
                    JournalOp::ModeConfirmed { mode } => mode_outcomes.push(Ok(mode)),
                    JournalOp::ModeRefused { mode, reason } => {
                        mode_outcomes.push(Err((mode, reason)))
                    }
                    op => writer.apply(op)?,
                }
            }
            Ok(())
        });
        if let Err(error) = applied {
            tracing::warn!(session = %session, code = error.code, "a chat line could not be journaled");
        }
        if let Some(agent_ref) = learned
            && let Err(error) = self.learn_chat_ref(session, agent_ref)
        {
            tracing::warn!(session = %session, code = error.code, "a chat run's conversation id could not be kept");
        }
        for (model, effort, overwrite) in learned_options {
            if let Err(error) = self.learn_chat_options(session, model, effort, overwrite) {
                tracing::warn!(session = %session, code = error.code, "a chat run's options could not be kept");
            }
        }
        for outcome in mode_outcomes {
            match outcome {
                Ok(mode) => self.confirm_chat_mode(session, &run, &mode),
                Err((mode, reason)) => self.refuse_chat_mode(session, &run, &mode, &reason),
            }
        }
        for bytes in sends {
            if run.pipe.write(&bytes).is_err() {
                tracing::warn!(session = %session, "a chat run did not take an answer the adapter wrote");
            }
        }
    }

    fn confirm_chat_mode(&self, session: &str, run: &ChatRun, mode: &str) {
        *lock(&run.previous_mode) = None;
        let Ok(Some(row)) = self.store().get_agent_session(session) else {
            return;
        };
        if row.mode.permission_mode.as_deref() != Some(mode) || row.mode.confirmed {
            return;
        }
        let confirmed = massorca_core_store::RunMode {
            permission_mode: row.mode.permission_mode,
            source: row.mode.source,
            confirmed: true,
        };
        if self
            .store()
            .set_agent_session_mode(session, &confirmed)
            .is_ok()
        {
            let mut live = lock(&self.inner.status);
            if let Ok(fresh) = self.reload(session)
                && let Ok(shown) = self.view_with(&mut live, fresh)
            {
                drop(live);
                self.notify(Change::Updated(Box::new(shown)));
            }
        }
    }

    fn refuse_chat_mode(&self, session: &str, run: &ChatRun, mode: &str, reason: &str) {
        let prev = lock(&run.previous_mode).take();
        if let Ok(Some(row)) = self.store().get_agent_session(session)
            && (mode.is_empty() || row.mode.permission_mode.as_deref() == Some(mode))
            && !row.mode.confirmed
            && let Some(prev_mode) = prev
            && self
                .store()
                .set_agent_session_mode(session, &prev_mode)
                .is_ok()
        {
            let mut live = lock(&self.inner.status);
            if let Ok(fresh) = self.reload(session)
                && let Ok(shown) = self.view_with(&mut live, fresh)
            {
                drop(live);
                self.notify(Change::Updated(Box::new(shown)));
            }
        }
        if !mode.is_empty()
            && reason.contains("--dangerously-skip-permissions")
            && !self.chat_is_busy(session)
            && let Ok(Some(row)) = self.store().get_agent_session(session)
            && row.agent_ref.is_some()
            && self
                .declared_kind(&row.kind)
                .is_ok_and(|decl| decl.resumable())
        {
            let agents = self.clone();
            let session_id = session.to_owned();
            let target_mode = mode.to_owned();
            let run_id = run.run_id.clone();
            let _ = std::thread::Builder::new()
                .name("chat-mode-relaunch".to_owned())
                .spawn(move || {
                    if agents
                        .chat_run(&session_id)
                        .is_none_or(|live| live.run_id != run_id)
                    {
                        return;
                    }
                    let starts_as_admin = agents
                        .store()
                        .agent_session_starts_as_admin(&session_id)
                        .ok()
                        .flatten()
                        .unwrap_or(false);
                    let grant = if starts_as_admin {
                        SecretGrant::Provide
                    } else {
                        SecretGrant::Withhold("chat mode relaunch preserves original secret grant")
                    };
                    agents.stop_chat_run(&session_id, false);
                    let _ = agents.resume(&session_id, Some(&target_mode), grant);
                });
        }
    }

    /// Keeps the conversation id a chat run named as the session's agent ref, when it has none (decision 0173): the same
    /// rule a hook report's learned ref follows, so a fork never keeps its source's.
    fn learn_chat_ref(&self, session: &str, agent_ref: String) -> Result<(), AgentError> {
        let live = lock(&self.inner.status);
        let Some(row) = self.store().get_agent_session(session)? else {
            return Ok(());
        };
        if row.agent_ref.is_some() {
            return Ok(());
        }
        let Some(kept) = self.kept_learned_ref(&row, Some(agent_ref))? else {
            return Ok(());
        };
        let changed = self
            .store()
            .set_agent_session_ref_if_unset(session, &kept)?;
        drop(live);
        if changed && let Ok(shown) = self.show(session) {
            self.notify(Change::Updated(Box::new(shown)));
        }
        Ok(())
    }

    /// Updates a chat session's recorded model/effort when the CLI reports them (`get_state` or live change events).
    fn learn_chat_options(
        &self,
        session: &str,
        model: Option<String>,
        effort: Option<String>,
        overwrite: bool,
    ) -> Result<(), AgentError> {
        let live = lock(&self.inner.status);
        let Some(row) = self.store().get_agent_session(session)? else {
            return Ok(());
        };
        let decl = self.declared_kind(&row.kind)?;
        let origin = self
            .store()
            .agent_session_origin(session)?
            .unwrap_or_default();
        let next_model = match (model.as_deref(), origin.model.as_deref(), overwrite) {
            (Some(m), None, _) | (Some(m), Some(_), true)
                if decl.option_args(Some(m), None).is_ok() =>
            {
                Some(m.to_owned())
            }
            _ => origin.model.clone(),
        };
        let next_effort = match (effort.as_deref(), origin.effort.as_deref(), overwrite) {
            (Some(e), None, _) | (Some(e), Some(_), true)
                if decl.option_args(next_model.as_deref(), Some(e)).is_ok() =>
            {
                Some(e.to_owned())
            }
            _ => origin.effort.clone(),
        };
        if next_model == origin.model && next_effort == origin.effort {
            return Ok(());
        }
        self.store().set_agent_session_options(
            session,
            next_model.as_deref(),
            next_effort.as_deref(),
        )?;
        drop(live);
        if let Ok(shown) = self.show(session) {
            self.notify(Change::Updated(Box::new(shown)));
        }
        Ok(())
    }

    /// A chat run's end: recorded through the session's exit path, then its open turn ends (`interrupted` when the run
    /// was stopped, `unverifiable` otherwise: nothing says how it ended).
    fn on_chat_exit(&self, session: &str, run_id: &str, exit: RunExit) {
        let stopped = exit.reason != RunExitReason::Exited;
        let exit_failed = exit.code.is_some_and(|code| code != 0) || exit.signal.is_some();
        let stderr = self
            .chat_run(session)
            .filter(|run| run.run_id == run_id)
            .map(|run| run.pipe.stderr_tail())
            .unwrap_or_default();
        {
            let mut live = lock(&self.inner.status);
            match self.store().get_agent_session(session) {
                Ok(Some(mut row)) if row.exit.is_none() => {
                    if let Err(error) =
                        self.record_run_exit(&mut live, &mut row, RunRef::Chat(run_id), exit)
                    {
                        tracing::warn!(session = %session, code = error.code, "a chat run's end could not be recorded");
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(session = %session, error = %error, "a chat run's end could not be read");
                }
            }
            let mut runs = lock(&self.inner.chat_runs);
            if let Some(run) = runs.get(session).filter(|run| run.run_id == run_id) {
                run.in_turn.store(false, Ordering::SeqCst);
                runs.remove(session);
            }
        }
        let stderr_cleaned = strip_ansi_escapes(&stderr);
        let stderr_trimmed = stderr_cleaned.trim();
        let has_journal = self
            .store()
            .chat_journal_head(session)
            .ok()
            .flatten()
            .is_some();
        if !stderr_trimmed.is_empty() && exit_failed && has_journal {
            let _ = self.change_journal(session, |writer| {
                writer.apply(crate::chat::JournalOp::Add {
                    key: None,
                    parent: None,
                    body: ChatItemBody::Notice {
                        level: NoticeLevel::Error,
                        text: stderr_trimmed.to_owned(),
                    },
                })
            });
        }
        if !has_journal {
            return;
        }
        let state = if stopped {
            TurnState::Interrupted
        } else {
            TurnState::Unverifiable
        };
        if let Err(error) =
            self.change_journal_inner(session, true, |writer| writer.end_turn(state, None))
        {
            tracing::warn!(session = %session, code = error.code, "a chat run's open turn could not be ended");
        }
    }

    /// Finalizes orphaned running `tool_use` / `subagent` items whose adapter keys are still known to `writer`.
    fn finalize_keyed_orphans(
        &self,
        session: &str,
        writer: &mut JournalWriter<'_>,
    ) -> Result<(), StoreError> {
        for (id, tool_use_id, body) in self.collect_orphaned_running_calls(session)? {
            for prefix in ["tool", "call", "tc"] {
                let key = format!("{prefix}:{tool_use_id}");
                if writer.item_id(&key).as_deref() == Some(id.as_str()) {
                    writer.apply(JournalOp::Replace { key, body })?;
                    break;
                }
            }
        }
        Ok(())
    }

    /// Finalizes any remaining orphaned running `tool_use` / `subagent` items (e.g. after a journal reopen) and
    /// appends their `ChatUpdate::Item` updates into `batch`.
    fn finalize_unkeyed_orphans(
        &self,
        session: &str,
        state: &JournalState,
        batch: &mut Option<massorca_protocol::methods::chat::ChatBatch>,
    ) -> Result<(), StoreError> {
        for (id, _, body) in self.collect_orphaned_running_calls(session)? {
            let Ok(body_json) = serde_json::to_string(&body) else {
                continue;
            };
            if let Some(row) = self
                .store()
                .replace_chat_item(session, &id, &body_json, None)?
            {
                let item = crate::chat::journal::item_of(row);
                let seq = item.seq;
                let update = massorca_protocol::methods::chat::ChatUpdate::Item { item };
                match batch.as_mut() {
                    Some(existing) => {
                        existing.cursor.seq = existing.cursor.seq.max(seq);
                        existing.updates.push(update);
                    }
                    None => {
                        *batch = Some(massorca_protocol::methods::chat::ChatBatch {
                            cursor: ChatCursor {
                                epoch: state.epoch.clone(),
                                seq,
                            },
                            updates: vec![update],
                            activity: None,
                        });
                    }
                }
            }
        }
        Ok(())
    }

    /// Scans `session`'s journal for any running `tool_use` or `subagent` items and builds their interrupted bodies.
    fn collect_orphaned_running_calls(
        &self,
        session: &str,
    ) -> Result<Vec<(String, String, ChatItemBody)>, StoreError> {
        use massorca_protocol::methods::chat::{SubagentStatus, ToolStatus};

        let mut orphaned = Vec::new();
        let mut before = None;
        loop {
            let (rows, has_older) = self.store().chat_items_before(session, before, 500)?;
            let Some(oldest) = rows.first() else {
                break;
            };
            let next_before = oldest.position;
            for row in rows {
                let item = crate::chat::journal::item_of(row);
                let replacement = match item.body {
                    ChatItemBody::ToolUse(mut tool)
                        if matches!(tool.status, ToolStatus::Started | ToolStatus::Updated) =>
                    {
                        let tool_use_id = tool.tool_use_id.clone();
                        tool.status = ToolStatus::Interrupted;
                        Some((tool_use_id, ChatItemBody::ToolUse(tool)))
                    }
                    ChatItemBody::Subagent {
                        tool_use_id,
                        description,
                        agent_type,
                        status: SubagentStatus::Running,
                    } => {
                        let key_id = tool_use_id.clone();
                        Some((
                            key_id,
                            ChatItemBody::Subagent {
                                tool_use_id,
                                description,
                                agent_type,
                                status: SubagentStatus::Interrupted,
                            },
                        ))
                    }
                    _ => None,
                };
                if let Some((tool_use_id, body)) = replacement {
                    orphaned.push((item.id, tool_use_id, body));
                }
            }
            if !has_older {
                break;
            }
            before = Some(next_before);
        }
        Ok(orphaned)
    }

    /// The adapter a chat run of `decl` speaks with, once its CLI's version is in range (decision 0101, D10), read under a
    /// gate: the cached support, with no wait for a pending probe. A caller waits before its gates with
    /// [`Self::prepare_chat_resume`].
    pub(crate) fn chat_adapter_of(
        &self,
        decl: &KindDecl,
        program: &Path,
    ) -> Result<Box<dyn ChatAdapter>, AgentError> {
        chat_adapter_for(self, decl, program, false)
    }

    /// Runs the version probe a chat resume of `selector` needs, waiting for a pending retry of it, so a caller can do it
    /// before taking its own gates; the result is cached, and the resume reads it without waiting. Does nothing for a
    /// session that is not a chat.
    pub fn prepare_chat_resume(&self, selector: &str) {
        let Ok(row) = self.resolve(selector) else {
            return;
        };
        if self.run_type_of(&row.id).ok() == Some(RunType::Chat)
            && let Ok((decl, program)) = self.resumable_kind(&row)
        {
            let _ = self.chat_support(&decl, &program);
            let _ = crate::instructions::help_output(&decl, &program);
        }
    }

    pub(super) fn chat_run(&self, session: &str) -> Option<Arc<ChatRun>> {
        lock(&self.inner.chat_runs).get(session).cloned()
    }

    /// Epoch milliseconds when `session`'s live chat run last emitted journal updates (`None` if not a live chat).
    pub fn chat_last_output_at_ms(&self, session: &str) -> Option<i64> {
        self.chat_run(session)
            .filter(|run| run.is_live())
            .map(|run| run.last_output_at_ms.load(Ordering::Relaxed))
    }

    /// The newest standard error of a session's chat run, for the exit's evidence (decision 0160).
    pub(super) fn chat_output(&self, session: &str) -> Option<String> {
        self.chat_run(session).map(|run| run.pipe.stderr_tail())
    }

    /// A session's run type, from the store.
    pub(super) fn run_type_of(&self, session: &str) -> Result<RunType, AgentError> {
        Ok(
            match self
                .store()
                .agent_session_run(session)?
                .map(|run| run.run_type)
            {
                Some(massorca_core_store::SessionRunType::Chat) => RunType::Chat,
                _ => RunType::Terminal,
            },
        )
    }

    /// The execution of a chat session with no recorded end: live while its run is, else ended now as a run gone
    /// without an end the service saw (after a service restart, say).
    pub(super) fn chat_execution(
        &self,
        live: &mut LiveRuns,
        row: &mut massorca_core_store::AgentSessionRow,
    ) -> Result<Execution, AgentError> {
        if self
            .chat_run(&row.id)
            .is_some_and(|run| !run.pipe.has_exited())
        {
            return Ok(running(TerminalState::Live));
        }
        match self
            .store()
            .agent_session_run(&row.id)?
            .and_then(|run| run.run_id)
        {
            Some(run_id) => self.record_run_exit(live, row, RunRef::Chat(&run_id), gone()),
            None => Ok(Execution {
                state: TerminalState::Exited,
                exit: None,
            }),
        }
    }

    /// Ends a session's chat run as [`Agents::stop`] does a terminal's: its input closes and it has the grace to end,
    /// then its tree is killed (at once with `force`). Called without the status lock: the end it waits for takes it.
    pub(super) fn stop_chat_run(&self, session: &str, force: bool) {
        if let Some(run) = self.chat_run(session) {
            if self.caller_is_parent_of(session) {
                run.stopped_by_parent.store(true, Ordering::SeqCst);
            }
            run.pipe.stop(force, RunExitReason::Killed, KILL_GRACE);
        }
    }

    fn caller_is_parent_of(&self, session: &str) -> bool {
        let Some(caller) = &self.caller else {
            return false;
        };
        self.store()
            .get_agent_session(session)
            .ok()
            .flatten()
            .is_some_and(|row| row.parent_id.as_deref() == Some(caller.session.as_str()))
    }

    /// Ends every chat run as the service stops; each end is recorded as `service_stopped`.
    pub fn stop_chat_runs(&self) {
        let runs: Vec<_> = lock(&self.inner.chat_runs).values().cloned().collect();
        for run in runs {
            run.pipe
                .stop(true, RunExitReason::ServiceStopped, KILL_GRACE);
        }
    }

    /// Drops what the service holds for a forgotten session's chat.
    pub(super) fn forget_chat(&self, session: &str) {
        lock(&self.inner.journals).remove(session);
        lock(&self.inner.chat_runs).remove(session);
    }

    /// The id of a chat session; [`codes::AGENT_NOT_CHAT`] for a session that is not one.
    fn chat_session(&self, selector: &str) -> Result<String, AgentError> {
        let row = self.resolve(selector)?;
        if self.run_type_of(&row.id)? != RunType::Chat {
            return Err(not_chat(&row.id));
        }
        Ok(row.id)
    }

    /// The opening events of `agent.chat.subscribe` (decision 0101, D4): without `after`, a snapshot of the newest page;
    /// with a current `after`, one batch of every item changed after it; with one that cannot be served, a `reset` and a
    /// snapshot. Read under the journal lock, so the returned cursor says which later batches the stream still sends.
    pub fn chat_open(
        &self,
        selector: &str,
        after: Option<&ChatCursor>,
        limit: Option<u32>,
    ) -> Result<ChatOpened, AgentError> {
        let session = self.chat_session(selector)?;
        let activity = self.show(&session)?.activity;
        let mut journals = lock(&self.inner.journals);
        if !journals.contains_key(&session) {
            let state = JournalState::open(self.store(), &session)?;
            journals.insert(session.clone(), state);
        }
        let epoch = journals
            .get(&session)
            .map(|state| state.epoch.clone())
            .unwrap_or_default();
        let mut events = Vec::new();
        if let Some(after) = after {
            match journal::replay(self.store(), &session, after)? {
                Ok(batch) => {
                    let cursor = batch.cursor.clone();
                    events.push(ChatEvent::Batch(batch));
                    return Ok(ChatOpened {
                        session,
                        events,
                        cursor,
                    });
                }
                Err(reason) => events.push(ChatEvent::Reset { reason }),
            }
        }
        let page = journal::newest_page(self.store(), &session, &epoch, page_limit(limit))?;
        let cursor = page.cursor.clone();
        events.push(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: page.cursor,
            items: page.items,
            has_older: page.has_older,
            latest_turn: page.latest_turn,
            activity,
        })));
        Ok(ChatOpened {
            session,
            events,
            cursor,
        })
    }

    /// Whether the chat session's journal records the absolute `path` as written by one of its file-writing tools
    /// (REM-27). Another chat's journal is never read.
    pub fn chat_records_write(&self, session: &str, path: &str) -> Result<bool, AgentError> {
        let session = self.chat_session(session)?;
        let needle = recorded_writes::json_needle(path);
        Ok(self
            .store()
            .chat_write_items(&session, &needle)?
            .into_iter()
            .map(journal::item_of)
            .any(|item| recorded_writes::records_write(&item.body, path)))
    }

    /// `agent.chat.history` (decision 0101, D5): the items before the position in `before`, oldest first, or the newest
    /// page without it. A `before` from another epoch is [`codes::AGENT_CURSOR_STALE`].
    pub fn chat_history(&self, params: &ChatHistoryParams) -> Result<ChatHistoryPage, AgentError> {
        let session = self.chat_session(&params.session)?;
        let head = match self.store().chat_journal_head(&session)? {
            Some(head) => head,
            None => {
                let mut journals = lock(&self.inner.journals);
                let state = JournalState::open(self.store(), &session)?;
                journals.insert(session.clone(), state);
                self.store()
                    .chat_journal_head(&session)?
                    .ok_or_else(|| not_chat(&session))?
            }
        };
        if let Some(before) = &params.before
            && before.epoch != head.epoch
        {
            return Err(AgentError::new(
                codes::AGENT_CURSOR_STALE,
                format!("the cursor names another journal of session {session}; subscribe again"),
            ));
        }
        let (items, has_older) = self.store().chat_items_before(
            &session,
            params.before.as_ref().map(|before| before.seq),
            page_limit(params.limit),
        )?;
        Ok(ChatHistoryPage {
            epoch: head.epoch,
            items: items.into_iter().map(journal::item_of).collect(),
            has_older,
        })
    }
}

/// The adapter for a chat run of `decl` with its resolved `program`: the test dialect for a test service's chat kinds,
/// else the one the kind's `chat` block names, once the probed CLI version is in its range. With `wait`, a probe still
/// pending is waited for, bounded ([`Agents::chat_support`]); without, as under a gate, the cached support is read
/// ([`Agents::chat_support_now`]).
pub(super) fn chat_adapter_for(
    agents: &Agents,
    decl: &KindDecl,
    program: &Path,
    wait: bool,
) -> Result<Box<dyn ChatAdapter>, AgentError> {
    #[cfg(feature = "test-hooks")]
    if crate::chat::is_test_chat_kind(&decl.id) {
        return Ok(Box::new(crate::chat::TestAdapter::default()));
    }
    let support = if wait {
        agents.chat_support(decl, program)
    } else {
        agents.chat_support_now(decl, program)
    };
    let Some(chat) = support else {
        return Err(chat_unsupported(decl, None));
    };
    if !chat.supported {
        return Err(chat_unsupported(decl, Some(&chat)));
    }
    match decl.chat.as_ref().map(|chat| chat.adapter.as_str()) {
        Some(antigravity::ADAPTER_NAME) => Ok(Box::new(AntigravityAdapter::new())),
        Some(claude::ADAPTER_NAME) => {
            let allow_bypass = crate::instructions::help_output(decl, program)
                .is_some_and(|help| help.contains("--allow-dangerously-skip-permissions"));
            Ok(Box::new(ClaudeAdapter::for_cli(allow_bypass)))
        }
        Some(codex::ADAPTER_NAME) => Ok(Box::new(CodexAdapter::new())),
        Some(gentle_shell::ADAPTER_NAME) => Ok(Box::new(GentleShellAdapter::new())),
        _ => Err(chat_unsupported(decl, Some(&chat))),
    }
}

#[cfg(test)]
impl Agents {
    /// Registers a live chat run for tests with explicit process args (bypassing `adapter.launch_args`).
    pub(super) fn spawn_test_chat_run(
        &self,
        session: &str,
        program: std::path::PathBuf,
        args: Vec<String>,
        cwd: std::path::PathBuf,
        adapter: Box<dyn ChatAdapter>,
    ) -> Arc<ChatRun> {
        let run_id = self
            .store()
            .agent_session_run(session)
            .ok()
            .flatten()
            .and_then(|run| run.run_id)
            .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
        let (on_line, on_exit) = {
            let (lines, ends) = (Arc::downgrade(&self.inner), Arc::downgrade(&self.inner));
            let (line_session, end_session) = (session.to_owned(), session.to_owned());
            let (line_run, end_run) = (run_id.clone(), run_id.clone());
            (
                move |line: Line| {
                    if let Some(inner) = lines.upgrade() {
                        Self::owner_of(inner).on_chat_line(&line_session, &line_run, line);
                    }
                },
                move |exit: RunExit| {
                    if let Some(inner) = ends.upgrade() {
                        Self::owner_of(inner).on_chat_exit(&end_session, &end_run, exit);
                    }
                },
            )
        };
        let spec = PipeSpec {
            program,
            args,
            cwd,
            env: Vec::new(),
            remove_env: Vec::new(),
        };
        let pipe = pipe::spawn(&spec, on_line, on_exit).expect("test chat pipe spawns");
        let live_input = adapter.live_input();
        let run = Arc::new(ChatRun {
            run_id,
            token: "test-token".to_owned(),
            pipe,
            live_input,
            adapter: Mutex::new(adapter),
            delivering: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            in_turn: AtomicBool::new(false),
            stopped_by_parent: AtomicBool::new(false),
            last_output_at_ms: AtomicI64::new(now_ms()),
            mention: None,
            previous_mode: Mutex::new(None),
        });
        lock(&self.inner.chat_runs).insert(session.to_owned(), Arc::clone(&run));
        run.pipe.release();
        run
    }
}

/// Strips ANSI CSI (`ESC [ ...`) and OSC (`ESC ] ... BEL/ST`) escape sequences from `text`.
fn strip_ansi_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for next in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(next) = chars.next() {
                    if next == '\u{07}' {
                        break;
                    }
                    if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            Some(next) if ('\u{20}'..='\u{2f}').contains(&next) => {
                chars.next();
                for follow in chars.by_ref() {
                    if ('\u{30}'..='\u{7e}').contains(&follow) {
                        break;
                    }
                }
            }
            Some(next) if ('\u{40}'..='\u{7e}').contains(&next) => {
                chars.next();
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use massorca_core_store::{AgentSessionRow, RunExit, RunExitReason, RunMode, new_id, now_ms};
    use massorca_protocol::methods::chat::{ChatItemBody, NoticeLevel};

    use super::super::tests::service;
    use super::strip_ansi_escapes;
    use crate::chat::journal::JournalState;

    #[test]
    fn strip_ansi_escapes_removes_csi_and_osc_sequences() {
        assert_eq!(
            strip_ansi_escapes("\x1b[31merror:\x1b[0m bad input\n\x1b[1;33mhint\x1b[0m"),
            "error: bad input\nhint"
        );
        assert_eq!(
            strip_ansi_escapes(
                "\x1b]0;Window Title\x07\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\"
            ),
            "link"
        );
        assert_eq!(strip_ansi_escapes("\x1b[31m   \x1b[0m").trim(), "");
    }

    #[test]
    fn on_chat_exit_only_logs_stderr_notice_on_failure_and_strips_ansi() {
        let (agents, workspace_id, profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();

        let spawn_stderr_exit = |session_id: &str, exit_code: i32| {
            let row = AgentSessionRow {
                id: session_id.to_owned(),
                kind: "fake".to_owned(),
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
            };
            let run_id = new_id();
            agents
                .store()
                .insert_agent_session_started(
                    &row,
                    &massorca_core_store::SessionOrigin::default(),
                    Some(&run_id),
                    false,
                )
                .unwrap();
            {
                let mut journals = super::super::lock(&agents.inner.journals);
                let state = JournalState::open(agents.store(), session_id).unwrap();
                journals.insert(session_id.to_owned(), state);
            }

            #[cfg(windows)]
            let (program, args) = {
                let ps = profile.path().join(format!("stderr-{session_id}.ps1"));
                std::fs::write(
                    &ps,
                    format!(
                        "$esc = [char]27; [Console]::Error.WriteLine((\"$esc[31mboom$esc[0m\")); Start-Sleep -Milliseconds 50; exit {exit_code}"
                    ),
                )
                .unwrap();
                (
                    std::path::PathBuf::from("powershell.exe"),
                    vec![
                        "-NoProfile".to_owned(),
                        "-ExecutionPolicy".to_owned(),
                        "Bypass".to_owned(),
                        "-File".to_owned(),
                        ps.to_string_lossy().into_owned(),
                    ],
                )
            };
            #[cfg(not(windows))]
            let (program, args) = (
                std::path::PathBuf::from("/bin/sh"),
                vec![
                    "-c".to_owned(),
                    format!("printf '\\033[31mboom\\033[0m\\n' >&2; sleep 0.05; exit {exit_code}"),
                ],
            );

            let run = agents.spawn_test_chat_run(
                session_id,
                program,
                args,
                std::path::PathBuf::from(&workspace_path),
                Box::new(crate::chat::TestAdapter::default()),
            );
            (run.run_id.clone(), run)
        };

        // 1. Real exit failure: ANSI sequences are stripped and NoticeLevel::Error is recorded.
        let failed_id = new_id();
        let (_run_id, _run) = spawn_stderr_exit(&failed_id, 1);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while agents.chat_run(&failed_id).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let history = agents
            .chat_history(&massorca_protocol::methods::chat::ChatHistoryParams {
                session: failed_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            history.items.iter().any(|item| matches!(
                &item.body,
                ChatItemBody::Notice {
                    level: NoticeLevel::Error,
                    text
                } if text == "boom"
            )),
            "expected ANSI-cleaned error notice, got: {:?}",
            history.items
        );

        // 2. Clean user stop (`stopped && !exit_failed`): no Error notice emitted even if stderr had output.
        let stopped_id = new_id();
        let (stopped_run_id, _stopped_run) = spawn_stderr_exit(&stopped_id, 0);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while agents.chat_run(&stopped_id).is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Also verify directly with `stopped && !exit_failed` via on_chat_exit.
        let direct_stopped_id = new_id();
        let (direct_run_id, _direct_run) = spawn_stderr_exit(&direct_stopped_id, 0);
        // Wait briefly so stderr is flushed into pipe before simulating a clean stop exit.
        std::thread::sleep(std::time::Duration::from_millis(250));
        agents.on_chat_exit(
            &direct_stopped_id,
            &direct_run_id,
            RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Killed,
                at: now_ms(),
            },
        );
        let clean_history = agents
            .chat_history(&massorca_protocol::methods::chat::ChatHistoryParams {
                session: direct_stopped_id,
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !clean_history.items.iter().any(|item| matches!(
                item.body,
                ChatItemBody::Notice {
                    level: NoticeLevel::Error,
                    ..
                }
            )),
            "clean user stop must not emit error notice: {:?}",
            clean_history.items
        );
        let _ = stopped_run_id;
    }

    #[test]
    fn delegated_child_interrupt_and_acp_cancel_notify_parent_without_breaking_top_level_idle() {
        use massorca_protocol::methods::agents::ActivityState;
        use std::sync::atomic::Ordering;
        use std::sync::{Arc, Mutex};

        #[derive(Default)]
        struct RecordingTestAdapter {
            inner: crate::chat::TestAdapter,
            encoded: Arc<Mutex<Vec<String>>>,
        }

        impl crate::chat::ChatAdapter for RecordingTestAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                self.inner.launch_args(planned)
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                self.inner.encode_prompt(text)
            }

            fn encode_approval(
                &mut self,
                request_id: &str,
                answer: &crate::chat::ApprovalAnswer,
            ) -> Option<Vec<u8>> {
                self.inner.encode_approval(request_id, answer)
            }

            fn forget_request(&mut self, request_id: &str) {
                self.inner.forget_request(request_id);
            }

            fn encode_interrupt(&mut self) -> Option<Vec<u8>> {
                self.inner.encode_interrupt()
            }

            fn translate(&mut self, line: &str) -> Vec<crate::chat::JournalOp> {
                self.inner.translate(line)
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
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        let insert_chat = |session_id: &str,
                           kind: &str,
                           parent_id: Option<&str>,
                           adapter: Box<dyn crate::chat::ChatAdapter>| {
            let row = AgentSessionRow {
                id: session_id.to_owned(),
                kind: kind.to_owned(),
                workspace_id: workspace_id.clone(),
                parent_id: parent_id.map(str::to_owned),
                title: None,
                read_only: parent_id.is_some(),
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
            let run = agents.spawn_test_chat_run(
                session_id,
                program.clone(),
                args.clone(),
                std::path::PathBuf::from(&workspace_path),
                adapter,
            );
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
                let state = JournalState::open(agents.store(), session_id).unwrap();
                journals.insert(session_id.to_owned(), state);
            }
            run
        };

        // 1. Top-level session interrupted transitions to Idle (no parent to notify).
        let parent_id = new_id();
        let parent_encoded = Arc::new(Mutex::new(Vec::new()));
        let _parent_run = insert_chat(
            &parent_id,
            "claude",
            None,
            Box::new(RecordingTestAdapter {
                inner: crate::chat::TestAdapter::default(),
                encoded: Arc::clone(&parent_encoded),
            }),
        );
        agents.prompt(&parent_id, "top-level task", false).unwrap();
        let interrupted = agents.chat_interrupt(&parent_id).unwrap();
        assert!(interrupted.interrupted);
        assert_eq!(
            agents.show(&parent_id).unwrap().activity.map(|a| a.state),
            Some(ActivityState::Idle)
        );
        assert!(agents.queue_list(&parent_id).unwrap().items.is_empty());

        // 2. Delegated child interrupted by user notifies parent with `interrupted`.
        let child_int_id = new_id();
        let child_int_run = insert_chat(
            &child_int_id,
            "claude",
            Some(&parent_id),
            Box::<crate::chat::TestAdapter>::default(),
        );
        agents.prompt(&child_int_id, "child work", false).unwrap();
        let child_int = agents.chat_interrupt(&child_int_id).unwrap();
        assert!(child_int.interrupted);
        assert!(child_int_run.finished.load(Ordering::SeqCst));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let noticed = loop {
            let items = agents.store().list_queued_prompts(&parent_id).unwrap();
            if let Some(item) = items.iter().find(|row| {
                row.internal
                    && row.text.contains(&child_int_id)
                    && row.text.contains("finished: interrupted.")
            }) {
                break item.text.clone();
            }
            if let Some(text) = parent_encoded
                .lock()
                .unwrap()
                .iter()
                .find(|text| {
                    text.contains(&child_int_id) && text.contains("finished: interrupted.")
                })
                .cloned()
            {
                break text;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for parent interrupt notice"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        assert!(noticed.contains("finished: interrupted."), "{noticed}");
        assert!(agents.queue_list(&parent_id).unwrap().items.is_empty());
        let parent_history = agents
            .chat_history(&massorca_protocol::methods::chat::ChatHistoryParams {
                session: parent_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !parent_history.items.iter().any(|item| matches!(
                &item.body,
                ChatItemBody::UserMessage { text, .. } if text.contains("MassOrca: child session ")
            )),
            "internal child interrupt notice must never insert a UserMessage in parent journal"
        );

        // 3. Delegated Antigravity ACP child cancelled via `stopReason: "cancelled"` notifies parent with `cancelled`.
        let child_acp_id = new_id();
        let child_acp_run = insert_chat(
            &child_acp_id,
            "antigravity",
            Some(&parent_id),
            Box::<crate::chat::AntigravityAdapter>::default(),
        );
        // Simulate opening handshake and turn in flight on the ACP adapter.
        let init_line = r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}"#;
        let _ = super::super::lock(&child_acp_run.adapter).opening();
        agents.on_chat_line(
            &child_acp_id,
            &child_acp_run.run_id,
            crate::chat::pipe::Line::Text(init_line.to_owned()),
        );
        let open_line = r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agy-child-1"}}"#;
        agents.on_chat_line(
            &child_acp_id,
            &child_acp_run.run_id,
            crate::chat::pipe::Line::Text(open_line.to_owned()),
        );
        agents
            .prompt(&child_acp_id, "acp child work", false)
            .unwrap();
        let cancel_line = r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}"#;
        agents.on_chat_line(
            &child_acp_id,
            &child_acp_run.run_id,
            crate::chat::pipe::Line::Text(cancel_line.to_owned()),
        );
        assert!(child_acp_run.finished.load(Ordering::SeqCst));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let queued = agents.store().list_queued_prompts(&parent_id).unwrap();
            let in_queue = queued.iter().any(|row| {
                row.internal
                    && row.text.contains(&child_acp_id)
                    && row.text.contains("finished: cancelled.")
            });
            let in_stdin =
                parent_encoded.lock().unwrap().iter().any(|text| {
                    text.contains(&child_acp_id) && text.contains("finished: cancelled.")
                });
            if in_queue || in_stdin {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for parent ACP cancelled notice"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(agents.queue_list(&parent_id).unwrap().items.is_empty());
        let parent_history = agents
            .chat_history(&massorca_protocol::methods::chat::ChatHistoryParams {
                session: parent_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(
            !parent_history.items.iter().any(|item| matches!(
                &item.body,
                ChatItemBody::UserMessage { text, .. } if text.contains("MassOrca: child session ")
            )),
            "internal ACP cancelled notice must never insert a UserMessage in parent journal"
        );

        // 4. Delegated child interrupted by its own parent does NOT enqueue a notice.
        let child_by_parent_id = new_id();
        let _child_by_parent_run = insert_chat(
            &child_by_parent_id,
            "claude",
            Some(&parent_id),
            Box::<crate::chat::TestAdapter>::default(),
        );
        agents
            .prompt(&child_by_parent_id, "parent will cancel me", false)
            .unwrap();
        let project_id = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .project_id;
        let parent_identity = Arc::new(crate::RunIdentity {
            session: parent_id.clone(),
            workspace: workspace_id.clone(),
            project: project_id,
            workspace_only: false,
        });
        let parent_caller = agents.for_caller(Some(parent_identity));
        assert!(
            parent_caller
                .chat_interrupt(&child_by_parent_id)
                .unwrap()
                .interrupted
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        let queued = agents.store().list_queued_prompts(&parent_id).unwrap();
        assert!(
            !queued
                .iter()
                .any(|row| row.text.contains(&child_by_parent_id)),
            "parent-interrupted child must not notify parent: {queued:?}"
        );

        agents.stop_chat_run(&child_int_id, true);
        agents.stop_chat_run(&child_acp_id, true);
        agents.stop_chat_run(&child_by_parent_id, true);
        agents.stop_chat_run(&parent_id, true);
    }

    #[test]
    fn prompt_with_wire_stores_display_in_journal_and_sends_wire_to_adapter_and_exit_reconciles_orphans()
     {
        use massorca_protocol::methods::chat::{
            ChatHistoryParams, ChatItemBody, SubagentStatus, ToolStatus, ToolUse,
        };
        use std::sync::{Arc, Mutex};

        /// Minimal adapter recording every prompt string sent to stdin.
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

        let (agents, workspace_id, _profile) = service();
        let announced: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let ann_sink = Arc::clone(&announced);
        agents.set_prompt_listener(Box::new(move |prompt| {
            ann_sink.lock().unwrap().push(prompt.text);
        }));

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
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        let session_id = new_id();
        let encoded = Arc::new(Mutex::new(Vec::new()));
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: "claude".to_owned(),
            workspace_id,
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
        let run = agents.spawn_test_chat_run(
            &session_id,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        agents
            .begin_chat(
                &session_id,
                &run,
                Some("/massorca:swarm explore auth"),
                Some("[MassOrca Protocol]\nexplore auth"),
            )
            .unwrap();

        // Follow-up prompt with wire_prompt.
        agents
            .prompt_with_wire_and_reply(
                &session_id,
                "/massorca:boost check race",
                Some("[Boost Protocol]\ncheck race"),
                true,
                &[],
                None,
            )
            .unwrap();

        let sent = encoded.lock().unwrap().clone();
        assert_eq!(
            sent,
            vec![
                "[MassOrca Protocol]\nexplore auth",
                "[Boost Protocol]\ncheck race"
            ]
        );
        assert_eq!(
            *announced.lock().unwrap(),
            vec!["/massorca:boost check race".to_owned()]
        );

        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        let user_texts: Vec<&str> = history
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            user_texts,
            vec!["/massorca:swarm explore auth", "/massorca:boost check race"]
        );

        // Seed an orphaned running tool_use (keyed) and subagent (unkeyed, turn = None) and close open turn first.
        agents
            .change_journal(&session_id, |writer| {
                writer.end_turn(massorca_protocol::methods::chat::TurnState::Completed, None)?;
                writer.apply(crate::chat::JournalOp::Add {
                    key: Some("tool:orphan-1".to_owned()),
                    parent: None,
                    body: ChatItemBody::ToolUse(ToolUse {
                        tool_use_id: "orphan-1".to_owned(),
                        name: "PowerShell".to_owned(),
                        input_summary: "Get-Date".to_owned(),
                        status: ToolStatus::Started,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
                })
            })
            .unwrap();
        agents
            .store()
            .add_chat_item(
                &session_id,
                &massorca_core_store::NewChatItem {
                    id: "unkeyed-subagent",
                    turn: None,
                    parent: None,
                    at_ms: now_ms(),
                    item_type: "subagent",
                    body: &serde_json::to_string(&ChatItemBody::Subagent {
                        tool_use_id: "sub-orphan".to_owned(),
                        description: "Orphaned worker".to_owned(),
                        agent_type: Some("Explore".to_owned()),
                        status: SubagentStatus::Running,
                    })
                    .unwrap(),
                    text: None,
                },
                1000,
            )
            .unwrap();

        // Exit reconciles both orphaned items via change_journal.
        agents.on_chat_exit(
            &session_id,
            &run.run_id,
            RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: now_ms(),
            },
        );
        let after_exit = agents
            .chat_history(&ChatHistoryParams {
                session: session_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(after_exit.items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::ToolUse(tool)
                if tool.tool_use_id == "orphan-1" && tool.status == ToolStatus::Interrupted
        )));
        assert!(after_exit.items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::Subagent {
                tool_use_id,
                status: SubagentStatus::Interrupted,
                ..
            } if tool_use_id == "sub-orphan"
        )));
    }

    #[test]
    fn chat_interrupt_stops_running_background_tool_when_no_turn_is_open() {
        use massorca_protocol::methods::chat::{ChatHistoryParams, ToolStatus, ToolUse};

        let (agents, ws_id, _profile) = service();
        let session_id = "s-bg-stop".to_owned();
        agents
            .store()
            .insert_agent_session_started(
                &AgentSessionRow {
                    id: session_id.clone(),
                    kind: "claude".to_owned(),
                    workspace_id: ws_id,
                    parent_id: None,
                    title: Some("BG stop".to_owned()),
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
                Some("run-bg"),
                false,
            )
            .unwrap();
        agents
            .store()
            .open_chat_journal(&session_id, "e-bg")
            .unwrap();

        // Launch a background tool inside Turn 1, then complete Turn 1 so the background tool keeps running.
        agents
            .change_journal(&session_id, |writer| {
                writer.start_turn("run sleep in background")?;
                writer.apply(crate::chat::JournalOp::Add {
                    key: Some("tool:bg-sleep".to_owned()),
                    parent: None,
                    body: ChatItemBody::ToolUse(ToolUse {
                        tool_use_id: "bg-sleep".to_owned(),
                        name: "Bash".to_owned(),
                        input_summary: "sleep 60 && echo done".to_owned(),
                        status: ToolStatus::Updated,
                        output_summary: Some("Running in background".to_owned()),
                        truncated: false,
                        background: true,
                    }),
                })?;
                writer.end_turn(massorca_protocol::methods::chat::TurnState::Completed, None)
            })
            .unwrap();

        let interrupted = agents.chat_interrupt(&session_id).unwrap();
        assert!(
            interrupted.interrupted,
            "interrupt must stop lingering running background tool calls"
        );
        assert_eq!(interrupted.turn, None);

        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        assert!(history.items.iter().any(|item| matches!(
            &item.body,
            ChatItemBody::ToolUse(tool)
                if tool.tool_use_id == "bg-sleep" && tool.status == ToolStatus::Interrupted
        )));

        // Calling interrupt again once no turn or background task is running is a no-op.
        let again = agents.chat_interrupt(&session_id).unwrap();
        assert!(!again.interrupted);
    }

    #[test]
    fn prompt_with_annotations_records_them_on_user_message_while_sending_wire_prompt() {
        use std::sync::{Arc, Mutex};

        use massorca_protocol::codes;
        use massorca_protocol::methods::chat::{ChatAnnotationComment, ChatHistoryParams};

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
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        let session_id = new_id();
        let encoded = Arc::new(Mutex::new(Vec::<String>::new()));
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: "claude".to_owned(),
            workspace_id,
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
        let run = agents.spawn_test_chat_run(
            &session_id,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        agents.begin_chat(&session_id, &run, None, None).unwrap();

        let ann = ChatAnnotationComment {
            label: "Modo IA".to_owned(),
            selector: "#modo-ia".to_owned(),
            page_url: "https://example.test/app".to_owned(),
            page_title: Some("Example".to_owned()),
            comment: "Make pill compact".to_owned(),
            preview_png_base64: Some("AQID".to_owned()),
            preview_width: Some(96),
            preview_height: Some(32),
        };
        agents
            .prompt_with_wire_reply_and_annotations(
                &session_id,
                "Make pill compact",
                Some("[Browser Element Annotations]\nMake pill compact"),
                false,
                &[],
                None,
                std::slice::from_ref(&ann),
            )
            .unwrap();

        assert_eq!(
            *encoded.lock().unwrap(),
            vec!["[Browser Element Annotations]\nMake pill compact".to_owned()]
        );
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        let stored_anns = history
            .items
            .iter()
            .find_map(|item| match &item.body {
                ChatItemBody::UserMessage {
                    text, annotations, ..
                } if text == "Make pill compact" => Some(annotations.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(stored_anns, vec![ann]);

        // Oversized preview (> 256 KiB) is refused before altering the journal or stdin.
        let oversized = ChatAnnotationComment {
            label: "Big".to_owned(),
            selector: "#big".to_owned(),
            page_url: "https://example.test".to_owned(),
            page_title: None,
            comment: "Too big".to_owned(),
            preview_png_base64: Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                vec![1u8; massorca_protocol::methods::chat::MAX_ANNOTATION_PREVIEW_BYTES + 1],
            )),
            preview_width: None,
            preview_height: None,
        };
        let err = agents
            .prompt_with_wire_reply_and_annotations(
                &session_id,
                "Rejected",
                None,
                true,
                &[],
                None,
                &[oversized],
            )
            .unwrap_err();
        assert_eq!(err.code, codes::REQUEST_INVALID_PARAMS);

        agents.stop_chat_run(&session_id, true);
    }

    #[test]
    fn a_forced_prompt_mid_turn_on_a_live_input_dialect_is_written_at_once_and_the_turn_goes_on() {
        use std::sync::{Arc, Mutex};

        use massorca_protocol::codes;
        use massorca_protocol::methods::agents::ActivityState;
        use massorca_protocol::methods::chat::{ChatHistoryParams, TurnState};

        struct RecordingAdapter {
            live: bool,
            encoded: Arc<Mutex<Vec<String>>>,
        }

        impl crate::chat::ChatAdapter for RecordingAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.encoded.lock().unwrap().push(text.to_owned());
                format!(
                    "{text}
"
                )
                .into_bytes()
            }

            fn live_input(&self) -> bool {
                self.live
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

        let (agents, workspace_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let start = |live: bool, encoded: &Arc<Mutex<Vec<String>>>| {
            let (program, args) = if cfg!(windows) {
                (
                    std::path::PathBuf::from("cmd.exe"),
                    vec!["/C".to_owned(), "more".to_owned()],
                )
            } else {
                (std::path::PathBuf::from("/bin/cat"), Vec::new())
            };
            let session_id = new_id();
            let row = AgentSessionRow {
                id: session_id.clone(),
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
            };
            let run = agents.spawn_test_chat_run(
                &session_id,
                program,
                args,
                std::path::PathBuf::from(&workspace_path),
                Box::new(RecordingAdapter {
                    live,
                    encoded: Arc::clone(encoded),
                }),
            );
            agents
                .store()
                .insert_agent_session_started(
                    &row,
                    &massorca_core_store::SessionOrigin::default(),
                    Some(&run.run_id),
                    false,
                )
                .unwrap();
            agents.begin_chat(&session_id, &run, None, None).unwrap();
            session_id
        };

        let encoded = Arc::new(Mutex::new(Vec::<String>::new()));
        let live = start(true, &encoded);
        agents.prompt(&live, "first", false).unwrap();
        let working = agents.show(&live).unwrap();
        assert_eq!(
            working.activity.as_ref().map(|activity| activity.state),
            Some(ActivityState::Working)
        );
        assert!(working.live_input, "a live-input dialect says so mid-turn");
        // Unforced, the busy gate still refuses it: a client forces it because the session says live_input.
        assert_eq!(
            agents.prompt(&live, "second", false).unwrap_err().code,
            codes::AGENT_BUSY
        );
        agents.prompt(&live, "second", true).unwrap();
        assert_eq!(
            *encoded.lock().unwrap(),
            vec!["first".to_owned(), "second".to_owned()],
            "the forced prompt is written at once"
        );
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: live.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        let users: Vec<&str> = history
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(users, ["first", "second"], "shown at once");
        let turns: Vec<TurnState> = history
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::Turn(turn) => Some(turn.state),
                _ => None,
            })
            .collect();
        assert!(
            !turns.is_empty() && turns.iter().all(|state| *state == TurnState::Running),
            "the running turn is not ended: {turns:?}"
        );
        let still = agents.show(&live).unwrap();
        assert_eq!(
            still.activity.as_ref().map(|activity| activity.state),
            Some(ActivityState::Working)
        );
        assert!(still.live_input);

        let held = Arc::new(Mutex::new(Vec::<String>::new()));
        let queued = start(false, &held);
        agents.prompt(&queued, "first", false).unwrap();
        assert!(
            !agents.show(&queued).unwrap().live_input,
            "a dialect that holds mid-turn messages keeps them on the queue"
        );

        agents.stop_chat_run(&live, true);
        agents.stop_chat_run(&queued, true);
    }

    #[test]
    fn chat_interrupt_does_not_drain_queue_and_purges_swarm_wakeups() {
        use std::sync::{Arc, Mutex};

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
                Some(b"interrupt\n".to_vec())
            }

            fn translate(&mut self, _line: &str) -> Vec<crate::chat::JournalOp> {
                Vec::new()
            }
        }

        let (agents, ws_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&ws_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("cmd"),
                vec!["/C".to_owned(), "ping -n 30 127.0.0.1 > nul".to_owned()],
            )
        } else {
            (
                std::path::PathBuf::from("sh"),
                vec!["-c".to_owned(), "sleep 30".to_owned()],
            )
        };
        let session_id = new_id();
        let encoded = Arc::new(Mutex::new(Vec::new()));
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: "claude".to_owned(),
            workspace_id: ws_id,
            parent_id: None,
            title: Some("Swarm coordinator".to_owned()),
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
        let run = agents.spawn_test_chat_run(
            &session_id,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingAdapter {
                encoded: Arc::clone(&encoded),
            }),
        );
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
            let state = JournalState::open(agents.store(), &session_id).unwrap();
            journals.insert(session_id.clone(), state);
        }

        agents.prompt(&session_id, "initial task", false).unwrap();
        agents
            .queue_internal_prompt(&session_id, "[Swarm Board #1] @sw01 done", None)
            .unwrap();
        let user_followup = agents
            .queue_add(&session_id, "wait for my next instruction", None, false)
            .unwrap();

        let interrupted = agents.chat_interrupt(&session_id).unwrap();
        assert!(interrupted.interrupted);
        std::thread::sleep(std::time::Duration::from_millis(120));

        assert_eq!(
            *encoded.lock().unwrap(),
            vec!["initial task".to_owned()],
            "interrupting must not auto-drain queued prompts onto stdin"
        );
        let raw_rows = agents.store().list_queued_prompts(&session_id).unwrap();
        assert_eq!(
            raw_rows.len(),
            1,
            "internal swarm wakeups must be purged on interrupt while user prompts stay queued"
        );
        assert_eq!(raw_rows[0].id, user_followup.id);
        assert!(!raw_rows[0].internal);

        agents.stop_chat_run(&session_id, true);
    }

    #[test]
    fn begin_chat_with_attachments_sends_mentions_and_images_even_without_prompt_text() {
        use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody};
        use std::sync::{Arc, Mutex};

        type ImageCallLog = Arc<Mutex<Vec<(String, Vec<String>)>>>;

        struct RecordingImageAdapter {
            calls: ImageCallLog,
        }

        impl crate::chat::ChatAdapter for RecordingImageAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }

            fn encode_prompt(&mut self, text: &str) -> Vec<u8> {
                self.calls
                    .lock()
                    .unwrap()
                    .push((text.to_owned(), Vec::new()));
                format!("{text}\n").into_bytes()
            }

            fn encode_prompt_with_images(
                &mut self,
                text: &str,
                images: &[crate::chat::adapter::PromptImage],
            ) -> Option<Vec<u8>> {
                let media_types = images.iter().map(|img| img.media_type.to_owned()).collect();
                self.calls
                    .lock()
                    .unwrap()
                    .push((text.to_owned(), media_types));
                Some(format!("{text}\n").into_bytes())
            }

            fn carries_images(&self) -> bool {
                true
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

        let (agents, workspace_id, _profile) = service();
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let notes = std::path::Path::new(&workspace_path).join("notes.txt");
        let shot = std::path::Path::new(&workspace_path).join("shot.png");
        std::fs::write(&notes, b"hello").unwrap();
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();

        let files = crate::attachments::resolve(
            std::path::Path::new(&workspace_path),
            &["notes.txt".to_owned(), "shot.png".to_owned()],
        )
        .unwrap();

        let (program, args) = if cfg!(windows) {
            (
                std::path::PathBuf::from("cmd.exe"),
                vec!["/C".to_owned(), "more".to_owned()],
            )
        } else {
            (std::path::PathBuf::from("/bin/cat"), Vec::new())
        };

        let session_id = new_id();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let row = AgentSessionRow {
            id: session_id.clone(),
            kind: "claude".to_owned(),
            workspace_id,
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
        let run = agents.spawn_test_chat_run(
            &session_id,
            program,
            args,
            std::path::PathBuf::from(&workspace_path),
            Box::new(RecordingImageAdapter {
                calls: Arc::clone(&calls),
            }),
        );
        agents
            .store()
            .insert_agent_session_started(
                &row,
                &massorca_core_store::SessionOrigin::default(),
                Some(&run.run_id),
                false,
            )
            .unwrap();
        agents
            .begin_chat_with_attachments(&session_id, &run, None, None, &files)
            .unwrap();

        assert_eq!(
            *calls.lock().unwrap(),
            vec![(
                "(attached: notes.txt)".to_owned(),
                vec!["image/png".to_owned()]
            )]
        );
        let history = agents
            .chat_history(&ChatHistoryParams {
                session: session_id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        let user_texts: Vec<&str> = history
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(user_texts, vec!["@file:notes.txt @file:shot.png"]);

        agents.stop_chat_run(&session_id, true);
    }

    #[test]
    fn start_chat_session_with_attachments_validates_files_and_propagates_to_first_turn() {
        use massorca_protocol::codes;
        use massorca_protocol::methods::agents::AgentStartParams;
        use massorca_protocol::methods::chat::{ChatHistoryParams, ChatItemBody, RunType};

        struct ProfileOnlyKinds;
        impl crate::KindPackages for ProfileOnlyKinds {
            fn kinds(&self) -> Vec<crate::PackageKind> {
                Vec::new()
            }
        }

        let (agents, workspace_id, profile) = super::super::tests::service_searching(
            std::sync::Arc::new(ProfileOnlyKinds),
            crate::VendorSearch::fixed(crate::SearchEnv::default()),
        );
        let workspace_path = agents
            .inner
            .config
            .workspaces
            .show_workspace(&workspace_id)
            .unwrap()
            .path;
        std::fs::create_dir_all(&workspace_path).unwrap();
        let ws_root = std::path::Path::new(&workspace_path);
        std::fs::write(ws_root.join("notes.txt"), b"check this file").unwrap();
        let staged_dir = ws_root.join(".massorca").join("attachments");
        std::fs::create_dir_all(&staged_dir).unwrap();
        std::fs::write(staged_dir.join("pasted.png"), b"\x89PNG\r\n\x1a\n").unwrap();
        std::fs::write(staged_dir.join("bad.bmp"), b"BM").unwrap();

        let log_path = profile.path().join("chat-start-attachments.log");
        let wrapper = {
            let log = log_path.display().to_string();
            #[cfg(windows)]
            {
                let log_ps = log.replace('\'', "''");
                let ps_path = profile.path().join("fake-chat-att.ps1");
                std::fs::write(
                    &ps_path,
                    format!(
                        "if ($args -contains '--version') {{ Write-Output '2.1.300 (Fake Claude)'; exit 0 }}; while (($l = [Console]::In.ReadLine()) -ne $null) {{ [IO.File]::AppendAllText('{log_ps}', $l + \"`n\") }}"
                    ),
                )
                .unwrap();
                let cmd_path = profile.path().join("fake-chat-att.cmd");
                std::fs::write(
                    &cmd_path,
                    format!(
                        "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                        ps_path.display()
                    ),
                )
                .unwrap();
                cmd_path
            }
            #[cfg(not(windows))]
            {
                use std::os::unix::fs::PermissionsExt;
                let log_sh = log.replace('\'', "'\\''");
                let sh_path = profile.path().join("fake-chat-att.sh");
                std::fs::write(
                    &sh_path,
                    format!(
                        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = \"--version\" ]; then echo '2.1.300 (Fake Claude)'; exit 0; fi; done\ncat >> '{log_sh}'\n"
                    ),
                )
                .unwrap();
                let mut perms = std::fs::metadata(&sh_path).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&sh_path, perms).unwrap();
                sh_path
            }
        };
        crate::chat::version::allow_test_version_probe(&wrapper);

        let kinds_dir = profile.path().join("agents").join("kinds");
        std::fs::create_dir_all(&kinds_dir).unwrap();
        std::fs::write(
            kinds_dir.join("claude.json"),
            serde_json::json!({
                "id": "claude",
                "name": "Claude",
                "program": [wrapper.to_string_lossy()],
                "args": [],
                "prompt": { "mode": "argv", "mention": "@{path}" },
                "chat": { "adapter": "claude-stream-json", "min_version": "0.0.0", "max_major": 99 }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            kinds_dir.join("codex.json"),
            serde_json::json!({
                "id": "codex",
                "name": "Codex",
                "program": [wrapper.to_string_lossy()],
                "args": [],
                "prompt": { "mode": "argv" },
                "chat": { "adapter": "codex-app-server", "min_version": "0.0.0", "max_major": 99 }
            })
            .to_string(),
        )
        .unwrap();

        let base_params = AgentStartParams {
            account: None,
            workspace: Some(workspace_id.clone()),
            kind: "claude".to_owned(),
            prompt: Some("fix this".to_owned()),
            args: Vec::new(),
            env: Default::default(),
            read_only: false,
            title: None,
            cols: None,
            rows: None,
            request_id: None,
            permission_mode: None,
            model: None,
            fast: None,
            effort: None,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        };

        // 1. Rejects path traversal outside workspace before spawning.
        let outside_err = agents
            .start_chat_session_with_attachments(
                base_params.clone(),
                &["../outside.txt".to_owned()],
                crate::SecretGrant::Provide,
            )
            .unwrap_err();
        assert_eq!(outside_err.code, codes::AGENT_ATTACHMENT_INVALID);

        // 2. Rejects unsupported image extensions before spawning.
        let bmp_err = agents
            .start_chat_session_with_attachments(
                base_params.clone(),
                &[".massorca/attachments/bad.bmp".to_owned()],
                crate::SecretGrant::Provide,
            )
            .unwrap_err();
        assert_eq!(bmp_err.code, codes::AGENT_ATTACHMENT_UNSUPPORTED);

        // 3. Rejects image attachments for a chat adapter that does not carry images before spawning.
        let codex_err = agents
            .start_chat_session_with_attachments(
                AgentStartParams {
                    kind: "codex".to_owned(),
                    ..base_params.clone()
                },
                &[".massorca/attachments/pasted.png".to_owned()],
                crate::SecretGrant::Provide,
            )
            .unwrap_err();
        assert_eq!(codex_err.code, codes::AGENT_ATTACHMENT_UNSUPPORTED);
        assert!(
            agents.list(Some(&workspace_id)).unwrap().is_empty(),
            "rejected attachment validation must not insert any session"
        );

        // 4. Valid text + PNG attachments propagate through to the journal and stdin stream.
        let started = agents
            .start_chat_session_with_attachments(
                base_params,
                &[
                    "notes.txt".to_owned(),
                    ".massorca/attachments/pasted.png".to_owned(),
                ],
                crate::SecretGrant::Provide,
            )
            .expect("valid start attachments succeed");
        assert_eq!(started.run, RunType::Chat);

        let history = agents
            .chat_history(&ChatHistoryParams {
                session: started.id.clone(),
                before: None,
                limit: None,
            })
            .unwrap();
        let user_texts: Vec<&str> = history
            .items
            .iter()
            .filter_map(|item| match &item.body {
                ChatItemBody::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        // The transcript names every file, the image included; the agent still reads the kind's own mention.
        assert_eq!(
            user_texts,
            vec!["fix this @file:notes.txt @file:.massorca/attachments/pasted.png"]
        );

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut logged = String::new();
        while std::time::Instant::now() < deadline {
            if let Ok(content) = std::fs::read_to_string(&log_path)
                && content.contains("image/png")
                && content.contains("fix this @notes.txt")
            {
                logged = content;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert!(
            logged.contains("fix this @notes.txt") && logged.contains("image/png"),
            "expected stream-json prompt with mention and image block, got: {logged:?}"
        );

        agents.stop_chat_run(&started.id, true);
    }

    #[test]
    fn spawn_chat_run_injects_massorca_home_and_profile_from_profile_dir() {
        use std::path::PathBuf;
        use std::sync::Arc;

        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let profile_dir = home.join("profiles").join("teamwork");
        std::fs::create_dir_all(&profile_dir).unwrap();

        // 1. Helper unit checks: case-insensitive overwrite and remove_env preservation.
        assert_eq!(
            super::profile_env_from_dir(std::path::Path::new("/tmp/plain-dir")),
            None
        );
        let mut env = vec![
            (
                "massorca_home".to_owned(),
                massorca_core_terminal::EnvValue::new("/stale/home".to_owned()),
            ),
            (
                "MASSORCA_PROFILE".to_owned(),
                massorca_core_terminal::EnvValue::new("stale".to_owned()),
            ),
        ];
        let mut remove_env = vec![
            "MASSORCA_HOME".to_owned(),
            "massorca_profile".to_owned(),
            "CLAUDECODE".to_owned(),
        ];
        super::inject_profile_env(&profile_dir, &mut env, &mut remove_env);
        assert_eq!(remove_env, vec!["CLAUDECODE"]);
        assert_eq!(
            env.iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("MASSORCA_HOME"))
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
            vec![("MASSORCA_HOME", home.to_string_lossy().as_ref())]
        );
        assert_eq!(
            env.iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("MASSORCA_PROFILE"))
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>(),
            vec![("MASSORCA_PROFILE", "teamwork")]
        );

        // 2. End-to-end spawn_chat_run subprocess inherits derived MASSORCA_HOME and MASSORCA_PROFILE.
        let store = massorca_core_store::Store::open_in_memory().unwrap();
        let ws_dir = temp.path().join("work");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let ws_path = ws_dir.to_string_lossy().into_owned();
        let project_id = new_id();
        store
            .insert_project(&massorca_core_store::ProjectRow {
                id: project_id.clone(),
                kind: massorca_core_store::ProjectKind::Folder,
                path: ws_path.clone(),
                path_key: ws_path.clone(),
                name: "app".to_owned(),
                workspaces_root: temp.path().join("ws").to_string_lossy().into_owned(),
                added_at: now_ms(),
                base_ref: None,
                icon: None,
            })
            .unwrap();
        let workspace_id = new_id();
        store
            .insert_workspace(&massorca_core_store::WorkspaceRow {
                in_place: false,
                id: workspace_id.clone(),
                project_id,
                kind: massorca_core_store::WorkspaceKind::Folder,
                name: "main".to_owned(),
                path: ws_path.clone(),
                path_key: ws_path.clone(),
                branch: None,
                base_ref: None,
                created_branch: false,
                state: massorca_core_store::WorkspaceState::Ready,
                request_id: None,
                created_at: now_ms(),
                comment: None,
                name_generated: false,
            })
            .unwrap();
        let terminals = massorca_core_terminal::TerminalManager::new(
            massorca_core_terminal::ManagerConfig::new(
                massorca_core_terminal::shell::EnvSnapshot::current(),
                "test",
            ),
        );
        let agents = super::super::Agents::new(super::super::AgentsConfig {
            store: store.clone(),
            terminals: massorca_core_terminal::TerminalBackend::Embedded(terminals.clone()),
            workspaces: Arc::new(massorca_core_workspace::Workspaces::new(
                store,
                massorca_core_git::Git::with_binary("git"),
                temp.path().join("ws"),
            )),
            profile_dir: profile_dir.clone(),
            massorca_bin: PathBuf::from("massorca"),
            conversations_default: temp.path().join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(crate::packages::BuiltInPackages),
            vendor_env: None,
            vendor_search: crate::resolve::VendorSearch::fixed(crate::resolve::SearchEnv::current()),
            kind_settings: Some(crate::KindSettingsStore::in_memory()),
        });

        let env_log = temp.path().join("chat-env.txt");
        #[cfg(windows)]
        let (program, args) = {
            let ps = temp.path().join("dump-env.ps1");
            let log_ps = env_log.display().to_string().replace('\'', "''");
            std::fs::write(
                &ps,
                format!(
                    "$lines = @(\"HOME=$env:MASSORCA_HOME\", \"PROFILE=$env:MASSORCA_PROFILE\", \"SESSION=$env:MASSORCA_AGENT_SESSION\", \"TOKEN=$env:MASSORCA_AGENT_TOKEN\"); [IO.File]::WriteAllLines('{log_ps}', $lines)"
                ),
            )
            .unwrap();
            (
                PathBuf::from("powershell.exe"),
                vec![
                    "-NoProfile".to_owned(),
                    "-ExecutionPolicy".to_owned(),
                    "Bypass".to_owned(),
                    "-File".to_owned(),
                    ps.to_string_lossy().into_owned(),
                ],
            )
        };
        #[cfg(not(windows))]
        let (program, args) = {
            let sh = temp.path().join("dump-env.sh");
            let log_sh = env_log.display().to_string().replace('\'', "'\\''");
            std::fs::write(
                &sh,
                format!(
                    "#!/bin/sh\nprintf 'HOME=%s\\nPROFILE=%s\\nSESSION=%s\\nTOKEN=%s\\n' \"$MASSORCA_HOME\" \"$MASSORCA_PROFILE\" \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" > '{log_sh}'\n"
                ),
            )
            .unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&sh).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&sh, perms).unwrap();
            (sh, Vec::new())
        };

        let session_id = new_id();
        let mut plan_env = std::collections::BTreeMap::new();
        plan_env.insert(
            "MASSORCA_AGENT_SESSION".to_owned(),
            massorca_core_terminal::EnvValue::new(session_id.clone()),
        );
        plan_env.insert(
            "MASSORCA_AGENT_TOKEN".to_owned(),
            massorca_core_terminal::EnvValue::new("tok-chat-1".to_owned()),
        );
        plan_env.insert(
            "MASSORCA_HOME".to_owned(),
            massorca_core_terminal::EnvValue::new("/wrong/home".to_owned()),
        );
        let plan = crate::launch::LaunchPlan {
            program,
            args,
            env: plan_env,
            remove_env: vec!["MASSORCA_HOME".to_owned(), "MASSORCA_PROFILE".to_owned()],
            files: Vec::new(),
            agent_ref: None,
            pending_prompt: None,
            holds_secrets: false,
            mcp_servers: Vec::new(),
            subagents: Vec::new(),
        };
        struct PassthroughAdapter;
        impl crate::chat::ChatAdapter for PassthroughAdapter {
            fn launch_args(&mut self, planned: Vec<String>) -> Vec<String> {
                planned
            }
            fn encode_prompt(&mut self, _text: &str) -> Vec<u8> {
                Vec::new()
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

        let run = agents
            .spawn_chat_run(super::ChatLaunch {
                session: &session_id,
                token: "tok-chat-1".to_owned(),
                plan,
                workspace_id: &workspace_id,
                cwd: &ws_path,
                adapter: Box::new(PassthroughAdapter),
                mention: None,
            })
            .unwrap();
        run.pipe.discard();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !env_log.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let dumped = std::fs::read_to_string(&env_log).unwrap();
        assert!(
            dumped.contains(&format!("HOME={}", home.to_string_lossy())),
            "{dumped}"
        );
        assert!(dumped.contains("PROFILE=teamwork"), "{dumped}");
        assert!(
            dumped.contains(&format!("SESSION={session_id}")),
            "{dumped}"
        );
        assert!(dumped.contains("TOKEN=tok-chat-1"), "{dumped}");
        terminals.shutdown();
    }
}
