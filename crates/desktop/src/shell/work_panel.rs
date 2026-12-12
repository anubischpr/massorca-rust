//! The Work panel's strip and panes on the Canvas (D-SH-17, WorkPanelTabs.md, TerminalSurface.md).
//! The strip lists the terminals the store holds for the selected workspace. A selected terminal
//! with a view shows its TerminalSurface, attached through the bridge. Closing a running terminal's
//! tab asks first; "Keep running" drops the view and the process goes on in the service (decision
//! 0033), so its tab stays and "Show terminal" attaches it again.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, Context, Entity, SharedString, Subscription, Task, WeakEntity,
    Window, div, px,
};
use massorca_client::AttachUpdate;
use massorca_protocol::methods::agents::{ActivityState, AgentSession, AgentStartParams};
use massorca_protocol::methods::chat::ChatItemBody;
use massorca_protocol::methods::terminals::{Terminal, TerminalState};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::composer::{Composer, ComposerEvent};
use massorca_ui::components::dialog::{Dialog, DialogVariant};
use massorca_ui::components::menu::{MenuEntry, MenuItem};
use massorca_ui::components::model_picker::{Choice, PickerState};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::queued_message::{QueuedMessages, QueuedMessagesEvent};
use massorca_ui::components::terminal_surface::TerminalSurface;
use massorca_ui::components::terminal_surface::feed::FeedOutcome;
use massorca_ui::components::terminal_surface::grid_paint;
use massorca_ui::components::transcript::{
    TranscriptAction, TranscriptRow, TranscriptView, clamp_preview,
};
use massorca_ui::components::work_panel_tabs::{
    WorkPanelTabs, WorkTab, WorkTabKind, WorkTabsAction,
};
use massorca_ui::tokens::{
    RADIUS_FULL, RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{ActiveTheme, TextStyled, Theme};
use tokio::sync::watch;

use super::Shell;
use super::session_grid::pane_grid;
use super::session_view::{SessionCall, composer_terms, kind_name};
use super::transcript_rows::transcript_rows_for_activity;
use crate::model::agent_queue::queued_items;
use crate::model::chat_transcript::ChatTranscript;
use crate::model::regions::Region;
use crate::model::remote_sessions::host_label_of_session;
use crate::model::session_ended::is_agent_run_terminal;
use crate::model::start_page::VOICE_LATER;
use crate::model::terminals::{is_terminal_gone_code, new_terminal_params, shell_setting};
use crate::model::work_panel::{
    BROWSER_LATER, CloseStep, MARKDOWN_LATER, MOBILE_LATER, NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS,
    SideQuestionTab, WorkPanelSelection, WorkStrip, WorkStripTab, close_step, detached_text,
    new_terminal_grid, status_banner, terminal_strip_with_pinned, terminal_unavailable,
    work_strip_with_swarm,
};
use crate::service::{
    AttachRole, ConnectionState, ForgetSessionParams, Refusal, ServiceHandle, StoreState,
    StoreUpdate, StreamEnd, TerminalStream, TerminalStreamItem, feed_events,
};

/// The shell new terminals start (SET-01); empty uses the host default.
const TERMINAL_SHELL_KEY: &str = "terminal.shell";
const SIDE_QUESTION_PREVIEW_MAX_LINES: usize = 3;
const SIDE_QUESTION_PREVIEW_MAX_CHARS: usize = 180;
const SIDE_QUESTION_RECENT_MESSAGES: usize = 8;
const SIDE_QUESTION_MESSAGE_MAX_CHARS: usize = 280;
const SIDE_QUESTION_EXCERPT_MAX_CHARS: usize = 1200;
const SIDE_QUESTION_PROMPT_MAX_BYTES: usize = 4096;

/// One ephemeral side-question tab hosted in the Work panel.
#[derive(Debug)]
pub(super) struct SideQuestionSession {
    pub(super) tab_id: String,
    pub(super) workspace_id: String,
    pub(super) parent_session_id: String,
    pub(super) kind: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) title: String,
    pub(super) assistant_name: String,
    pub(super) excerpt_speaker: String,
    pub(super) excerpt_preview: String,
    pub(super) pending_context: Option<String>,
    pub(super) session_id: Option<String>,
    pub(super) starting: bool,
    pub(super) notice: Option<String>,
    pub(super) composer: Entity<Composer>,
    pub(super) dock: Entity<QueuedMessages>,
    queueing: bool,
    _events: Subscription,
    _dock_events: Subscription,
}

/// Shell-owned ephemeral side-question tabs and active tab override per workspace.
#[derive(Debug, Default)]
pub(super) struct SideQuestionsState {
    pub(super) sessions: Vec<SideQuestionSession>,
    pub(super) selection: WorkPanelSelection,
    next_id: u64,
}

impl SideQuestionsState {
    fn next_tab_id(&mut self) -> String {
        self.next_id = self.next_id.wrapping_add(1);
        format!("sq-{}", self.next_id)
    }

    fn tabs(&self) -> Vec<SideQuestionTab> {
        self.sessions
            .iter()
            .map(|sq| SideQuestionTab {
                id: sq.tab_id.clone(),
                workspace_id: sq.workspace_id.clone(),
                parent_session_id: sq.parent_session_id.clone(),
                title: sq.title.clone(),
                loading: sq.starting,
            })
            .collect()
    }

    pub(super) fn find(&self, tab_id: &str) -> Option<&SideQuestionSession> {
        self.sessions.iter().find(|sq| sq.tab_id == tab_id)
    }

    fn find_mut(&mut self, tab_id: &str) -> Option<&mut SideQuestionSession> {
        self.sessions.iter_mut().find(|sq| sq.tab_id == tab_id)
    }
}

/// One terminal's view: its surface, and the task that follows it through the bridge. Dropping
/// the view detaches; the terminal keeps running.
#[derive(Debug)]
pub(super) struct TerminalView {
    pub(super) surface: Entity<TerminalSurface>,
    _follow: Task<()>,
    /// Why the attach was refused; the pane offers Retry until an attach works.
    pub(super) failure: Option<String>,
    /// The protocol error code for `failure`, if the refusal carried one.
    pub(super) failure_code: Option<String>,
}

/// What the Work panel draws this frame, gathered by the shell.
pub(super) struct WorkFrame {
    shell: WeakEntity<Shell>,
    tabs: Vec<WorkTab>,
    selected: usize,
    unavailable: Vec<(WorkTabKind, &'static str)>,
    body: WorkBody,
    /// A refused call, under the strip: its title and its reason.
    notice: Option<(String, String)>,
}

/// How many frames a new terminal waits for the Work panel's pane to paint before it opens at the fixed size.
pub(super) const PANE_WAIT_FRAMES: u8 = 3;

/// The body under the strip, for the selected tab.
enum WorkBody {
    /// No terminal to show: the strip alone, with its empty state when it has no tabs.
    Empty,
    /// A new terminal waits for the pane to paint its size: a blank pane, measured by the probe.
    Measuring { size: Rc<Cell<Option<(f32, f32)>>> },
    /// The selected terminal has no view; "Show terminal" attaches it.
    Detached {
        workspace: String,
        terminal: String,
        text: &'static str,
        banner: Option<&'static str>,
    },
    /// The selected terminal is currently mounted in the active `Canvas::Session` view, so the
    /// Work panel avoids mounting the same `Entity<TerminalSurface>` concurrently.
    ShownInSession { size: Rc<Cell<Option<(f32, f32)>>> },
    /// The selected terminal's pane, or the refusal of its attach.
    Pane {
        workspace: String,
        terminal: String,
        surface: Entity<TerminalSurface>,
        banner: Option<&'static str>,
        failure: Option<String>,
        /// Where the pane records its size as it paints (`Shell::work_panel_size`).
        size: Rc<Cell<Option<(f32, f32)>>>,
    },
    /// An ephemeral read-only side-question chat session opened from a main transcript selection.
    SideQuestion(Box<SideQuestionFrame>),
    /// Live Workspace Swarm panel (`Overview | Board | Members`) for `/massorca:swarm`.
    Swarm {
        mission_id: String,
        coordinator_session_id: String,
    },
}

struct SideQuestionFrame {
    tab_id: String,
    session_id: Option<String>,
    assistant_name: String,
    excerpt_speaker: String,
    excerpt_preview: String,
    rows: Vec<TranscriptRow>,
    starting: bool,
    notice: Option<String>,
    composer: Entity<Composer>,
    queue: Option<Entity<QueuedMessages>>,
    host_unreachable: bool,
    host_label: String,
}

/// What one attach update left to do.
pub(super) enum Step {
    Continue,
    /// The emulator lost its place (a gap or a broken item): attach again without an offset.
    Reattach,
}

/// How one attach ended.
enum Flow {
    /// The link dropped: attach again once it is back.
    Attach,
    Done,
}

impl Shell {
    /// Returns the set of agent-run terminal IDs explicitly pinned in the Work panel.
    fn pinned_terminal_ids(&self) -> BTreeSet<String> {
        self.pinned_session_terminals.keys().cloned().collect()
    }

    fn workspace_work_strip(&self, state: &StoreState, workspace: Option<&str>) -> WorkStrip {
        let pinned = self.pinned_terminal_ids();
        let Some(workspace) = workspace else {
            return WorkStrip::default();
        };
        let terminals =
            terminal_strip_with_pinned(state, workspace, self.model.terminal_selection(), &pinned);
        let side_tabs = self.side_questions.tabs();
        let swarm_tabs = self.workspace_swarm_tabs(state, workspace);
        work_strip_with_swarm(
            &terminals,
            &side_tabs,
            &swarm_tabs,
            workspace,
            &self.side_questions.selection,
        )
    }

    /// The Work panel as this frame draws it: the selected workspace's strip, and the body of its
    /// selected terminal or ephemeral side question.
    pub(super) fn work_frame(&self, shell: WeakEntity<Shell>, cx: &App) -> WorkFrame {
        let state = self.store.read(cx).state();
        let workspace = self.model.current_workspace().map(str::to_owned);
        let strip = self.workspace_work_strip(state, workspace.as_deref());
        let unavailable =
            work_tab_unavailable(workspace.is_some(), state.connection.is_connected());
        let session_terminal = self.session_mounted_terminal(cx);
        let body = if self.pane_waits > 0 {
            WorkBody::Measuring {
                size: self.work_panel_size.clone(),
            }
        } else {
            match (
                workspace,
                strip.selected.and_then(|index| strip.tabs.get(index)),
            ) {
                (Some(_), Some(WorkStripTab::Terminal(tab)))
                    if session_terminal.as_deref() == Some(tab.id.as_str()) =>
                {
                    WorkBody::ShownInSession {
                        size: self.work_panel_size.clone(),
                    }
                }
                (Some(workspace), Some(WorkStripTab::Terminal(tab))) => {
                    match self.terminal_views.get(&tab.id) {
                        Some(view) => WorkBody::Pane {
                            workspace,
                            terminal: tab.id.clone(),
                            surface: view.surface.clone(),
                            banner: status_banner(tab.status),
                            failure: view.failure.clone(),
                            size: self.work_panel_size.clone(),
                        },
                        None => WorkBody::Detached {
                            workspace,
                            terminal: tab.id.clone(),
                            text: detached_text(tab.status),
                            banner: status_banner(tab.status),
                        },
                    }
                }
                (Some(_), Some(WorkStripTab::SideQuestion(tab))) => {
                    match self.side_questions.find(&tab.id) {
                        Some(sq) => {
                            let rows = sq
                                .session_id
                                .as_deref()
                                .map(|session_id| {
                                    let session_working = state
                                        .agents
                                        .iter()
                                        .find(|session| session.id == session_id)
                                        .is_some_and(|session| {
                                            session.execution.state != TerminalState::Exited
                                                && matches!(
                                                    session
                                                        .activity
                                                        .as_ref()
                                                        .map(|activity| activity.state),
                                                    Some(
                                                        ActivityState::Working
                                                            | ActivityState::Waiting
                                                    )
                                                )
                                        });
                                    self.chat_transcripts
                                        .get(session_id)
                                        .or_else(|| state.chat.get(session_id))
                                        .map(|transcript| {
                                            transcript_rows_for_activity(
                                                transcript,
                                                &[],
                                                session_working,
                                            )
                                        })
                                        .unwrap_or_else(|| {
                                            transcript_rows_for_activity(
                                                &ChatTranscript::default(),
                                                &[],
                                                session_working,
                                            )
                                        })
                                })
                                .unwrap_or_default();
                            let queue = sq.session_id.as_deref().and_then(|session_id| {
                                state
                                    .agent_queues
                                    .as_ref()
                                    .and_then(|queues| queues.get(session_id))
                                    .filter(|prompts| !prompts.is_empty())
                                    .map(|_| sq.dock.clone())
                            });
                            let notice = sq.notice.clone().or_else(|| {
                                sq.session_id
                                    .as_deref()
                                    .and_then(|id| self.session_notices.get(id).cloned())
                            });
                            let host_label = sq
                                .session_id
                                .as_deref()
                                .map(|id| host_label_of_session(state, id))
                                .unwrap_or_else(|| "this PC".to_owned());
                            WorkBody::SideQuestion(Box::new(SideQuestionFrame {
                                tab_id: sq.tab_id.clone(),
                                session_id: sq.session_id.clone(),
                                assistant_name: sq.assistant_name.clone(),
                                excerpt_speaker: sq.excerpt_speaker.clone(),
                                excerpt_preview: sq.excerpt_preview.clone(),
                                rows,
                                starting: sq.starting,
                                notice,
                                composer: sq.composer.clone(),
                                queue,
                                host_unreachable: self.service.is_none(),
                                host_label,
                            }))
                        }
                        None => WorkBody::Empty,
                    }
                }
                (Some(_), Some(WorkStripTab::Swarm(tab))) => WorkBody::Swarm {
                    mission_id: tab.mission_id.clone(),
                    coordinator_session_id: tab.coordinator_session_id.clone(),
                },
                _ => WorkBody::Empty,
            }
        };
        WorkFrame {
            shell,
            tabs: strip
                .tabs
                .iter()
                .map(|tab| match tab {
                    WorkStripTab::Terminal(tab) => {
                        WorkTab::new(WorkTabKind::Terminal, tab.title.clone())
                    }
                    WorkStripTab::SideQuestion(tab) => {
                        WorkTab::new(WorkTabKind::SideQuestion, tab.title.clone())
                            .loading(tab.loading)
                    }
                    WorkStripTab::Swarm(tab) => {
                        WorkTab::new(WorkTabKind::Swarm, tab.title.clone()).loading(tab.active)
                    }
                })
                .collect(),
            selected: strip.selected.unwrap_or(0),
            unavailable,
            body,
            notice: self.terminal_notice.clone(),
        }
    }

    /// Opens a blank ephemeral read-only side-question tab in the Work panel inheriting `kind`, `model`,
    /// `effort`, and `workspace` from `parent_session_id`. The backend chat session starts lazily on the first
    /// user question so no priming turn or context dump appears in the transcript.
    pub(super) fn open_side_question(
        &mut self,
        parent_session_id: &str,
        speaker: String,
        excerpt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = excerpt.trim();
        if trimmed.is_empty() {
            return;
        }
        let (workspace_id, kind, model, effort, assistant_name, pending_context, queueing) = {
            let state = self.store.read(cx).state();
            let Some(parent) = state
                .agents
                .iter()
                .find(|session| session.id == parent_session_id)
            else {
                return;
            };
            let transcript = self
                .chat_transcripts
                .get(parent_session_id)
                .or_else(|| state.chat.get(parent_session_id));
            let context = build_side_question_context(transcript, &speaker, trimmed);
            (
                parent.workspace_id.clone(),
                parent.kind.clone(),
                parent.meta.model.clone(),
                parent.meta.effort.clone(),
                kind_name(&parent.kind, &state.agent_kinds),
                context,
                state.agent_queues.is_some(),
            )
        };
        let tab_id = self.side_questions.next_tab_id();
        let preview = clamp_preview(
            trimmed,
            SIDE_QUESTION_PREVIEW_MAX_LINES,
            SIDE_QUESTION_PREVIEW_MAX_CHARS,
        );
        let (composer, dock, events, dock_events) =
            self.build_side_question_composer(&tab_id, queueing, cx);
        let has_service = self.service.is_some();
        let notice = (!has_service).then(|| "The service is not connected.".to_owned());
        self.side_questions.sessions.push(SideQuestionSession {
            tab_id: tab_id.clone(),
            workspace_id: workspace_id.clone(),
            parent_session_id: parent_session_id.to_owned(),
            kind,
            model,
            effort,
            title: "Side question".to_owned(),
            assistant_name,
            excerpt_speaker: speaker,
            excerpt_preview: preview,
            pending_context: Some(pending_context),
            session_id: None,
            starting: false,
            notice,
            composer: composer.clone(),
            dock,
            queueing,
            _events: events,
            _dock_events: dock_events,
        });
        self.model.show_region(Region::WorkPanel);
        self.side_questions
            .selection
            .select_side_question(&workspace_id, &tab_id);
        self.sync_side_questions(cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Starts the lazy side-question chat session on the user's first question, keeping only the user's clean
    /// question in the transcript while sending `pending_context` + question over `wire_prompt`.
    fn start_side_question_with_question(
        &mut self,
        tab_id: &str,
        question: String,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        if question.trim().is_empty() {
            return;
        }
        let Some(service) = self.service.clone() else {
            composer.update(cx, |composer, cx| {
                composer.set_error(Some("The service is not connected.".into()), cx);
            });
            return;
        };
        let params = {
            let Some(sq) = self.side_questions.find_mut(tab_id) else {
                return;
            };
            if sq.starting || sq.session_id.is_some() {
                return;
            }
            let wire_prompt = sq.pending_context.as_deref().map(|context| {
                let suffix = format!("\n\nUser question:\n{question}");
                let max_context = massorca_protocol::methods::agents::MAX_PROMPT_BYTES
                    .saturating_sub(suffix.len());
                let bounded_context = if context.len() > max_context {
                    truncate_utf8_bytes(context, max_context)
                } else {
                    context
                };
                format!("{bounded_context}{suffix}")
            });
            sq.starting = true;
            sq.notice = None;
            AgentStartParams {
                workspace: Some(sq.workspace_id.clone()),
                kind: sq.kind.clone(),
                prompt: Some(question),
                args: Vec::new(),
                env: BTreeMap::new(),
                read_only: true,
                title: Some("Side question".to_owned()),
                cols: None,
                rows: None,
                request_id: None,
                permission_mode: None,
                model: sq.model.clone(),
                effort: sq.effort.clone(),
                fast: None,
                account: None,
                trust_vendor_home: None,
                unlisted: true,
                side_question_of: Some(sq.parent_session_id.clone()),
                wire_prompt,
            }
        };
        composer.update(cx, |composer, cx| {
            composer.set_error(None, cx);
        });
        self.sync_side_questions(cx);
        let tab_id = tab_id.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_chat_start(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_start_side_question(&tab_id, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn build_side_question_composer(
        &mut self,
        tab_id: &str,
        queueing: bool,
        cx: &mut Context<Self>,
    ) -> (
        Entity<Composer>,
        Entity<QueuedMessages>,
        Subscription,
        Subscription,
    ) {
        let picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let composer = cx.new(|cx| {
            Composer::new(picker, Vec::new(), cx)
                .voice_unavailable(VOICE_LATER)
                .attach(false)
                .model_picker(false)
                .queueing(queueing)
        });
        let id = tab_id.to_owned();
        let events = cx.subscribe(
            &composer,
            move |shell, composer, event: &ComposerEvent, cx| match event {
                ComposerEvent::Send(text) => {
                    if let Some((session_id, starting)) = shell
                        .side_questions
                        .find(&id)
                        .map(|sq| (sq.session_id.clone(), sq.starting))
                    {
                        if let Some(session_id) = session_id {
                            shell.send_prompt(&session_id, text.clone(), composer.clone(), cx);
                        } else if !starting {
                            shell.start_side_question_with_question(
                                &id,
                                text.clone(),
                                composer.clone(),
                                cx,
                            );
                        }
                    }
                }
                ComposerEvent::Queue(text) => {
                    if let Some(session_id) = shell
                        .side_questions
                        .find(&id)
                        .and_then(|sq| sq.session_id.clone())
                    {
                        shell.queue_prompt(&session_id, text.clone(), composer.clone(), cx);
                    }
                }
                ComposerEvent::RetrySend => {
                    if let Some((session_id, starting)) = shell
                        .side_questions
                        .find(&id)
                        .map(|sq| (sq.session_id.clone(), sq.starting))
                    {
                        let text = composer.read(cx).composed_draft(cx);
                        if let Some(session_id) = session_id {
                            shell.send_prompt(&session_id, text, composer.clone(), cx);
                        } else if !starting {
                            shell.start_side_question_with_question(
                                &id,
                                text,
                                composer.clone(),
                                cx,
                            );
                        }
                    }
                }
                ComposerEvent::Stop => {
                    if let Some(session_id) = shell
                        .side_questions
                        .find(&id)
                        .and_then(|sq| sq.session_id.clone())
                    {
                        shell.stop_session(&session_id, cx);
                    }
                }
                _ => {}
            },
        );
        let dock = cx.new(|_| QueuedMessages::new());
        let id = tab_id.to_owned();
        let dock_events = cx.subscribe(&dock, move |shell, _, event: &QueuedMessagesEvent, cx| {
            if let Some(session_id) = shell
                .side_questions
                .find(&id)
                .and_then(|sq| sq.session_id.clone())
            {
                shell.on_queue_event(&session_id, event, cx);
            }
        });
        (composer, dock, events, dock_events)
    }

    fn finish_start_side_question(
        &mut self,
        tab_id: &str,
        answer: Result<AgentSession, Refusal>,
        cx: &mut Context<Self>,
    ) {
        let Some(sq) = self.side_questions.find_mut(tab_id) else {
            // The tab was already closed before start completed: clean up the orphaned session.
            if let Ok(started) = answer
                && let Some(service) = self.service.clone()
            {
                spawn_forget_side_question(service, started.id, cx);
            }
            return;
        };
        sq.starting = false;
        let composer = sq.composer.clone();
        match answer {
            Ok(started) => {
                sq.session_id = Some(started.id.clone());
                sq.pending_context = None;
                sq.notice = None;
                composer.update(cx, |composer, cx| {
                    composer.set_disabled_reason(None, cx);
                    composer.set_error(None, cx);
                    composer.set_draft("", cx);
                });
                if let Some(service) = &self.service {
                    service.watch_chat(&started.id);
                }
            }
            Err(refusal) => {
                let sentence = refusal.sentence();
                sq.notice = Some(format!("Could not start side question: {sentence}"));
                composer.update(cx, |composer, cx| {
                    composer.set_error(Some(sentence.into()), cx);
                });
            }
        }
        self.sync_side_questions(cx);
        cx.notify();
    }

    /// Keeps each side-question composer and queue dock synced with the store's session state.
    pub(super) fn sync_side_questions(&mut self, cx: &mut Context<Self>) {
        if self.side_questions.sessions.is_empty() {
            return;
        }
        let queueing = self.store.read(cx).state().agent_queues.is_some();
        for index in 0..self.side_questions.sessions.len() {
            if self.side_questions.sessions[index].queueing != queueing {
                let tab_id = self.side_questions.sessions[index].tab_id.clone();
                let draft = self.side_questions.sessions[index]
                    .composer
                    .read(cx)
                    .composed_draft(cx);
                let (composer, dock, events, dock_events) =
                    self.build_side_question_composer(&tab_id, queueing, cx);
                composer.update(cx, |c, cx| c.set_draft(&draft, cx));
                let sq = &mut self.side_questions.sessions[index];
                sq.composer = composer;
                sq.dock = dock;
                sq.queueing = queueing;
                sq._events = events;
                sq._dock_events = dock_events;
            }
        }
        let has_service = self.service.is_some();
        struct SideQuestionSnapshot {
            composer: Entity<Composer>,
            dock: Entity<QueuedMessages>,
            starting: bool,
            session_id: Option<String>,
            pending_ready: bool,
        }
        let snapshots: Vec<SideQuestionSnapshot> = self
            .side_questions
            .sessions
            .iter()
            .map(|sq| SideQuestionSnapshot {
                composer: sq.composer.clone(),
                dock: sq.dock.clone(),
                starting: sq.starting,
                session_id: sq.session_id.clone(),
                pending_ready: sq.pending_context.is_some(),
            })
            .collect();
        for SideQuestionSnapshot {
            composer,
            dock,
            starting,
            session_id,
            pending_ready,
        } in snapshots
        {
            let (busy, reason, queue_items, runs) = if starting {
                (false, Some("Starting…"), None, false)
            } else if let Some(session_id) = session_id.as_deref() {
                let call = self.session_calls.get(session_id).copied();
                let state = self.store.read(cx).state();
                let session = state.agents.iter().find(|s| s.id == session_id);
                let queue = state
                    .agent_queues
                    .as_ref()
                    .and_then(|queues| queues.get(session_id).cloned());
                match session {
                    Some(session) => {
                        let terms = composer_terms(session, false, call);
                        let runs = session.execution.state != TerminalState::Exited;
                        (terms.busy, terms.reason, queue, runs)
                    }
                    None => {
                        let reason = match call {
                            Some(SessionCall::Sending) => Some("Sending…"),
                            Some(SessionCall::Queueing) => Some("Queueing…"),
                            _ => None,
                        };
                        (false, reason, queue, true)
                    }
                }
            } else if !has_service {
                (false, Some("The service is not connected."), None, false)
            } else if pending_ready {
                (false, None, None, false)
            } else {
                (false, Some("Side question unavailable."), None, false)
            };
            composer.update(cx, |composer, cx| {
                composer.set_busy(busy, cx);
                composer.set_disabled_reason(reason.map(SharedString::from), cx);
                composer.set_resume_offered(false, cx);
            });
            if let Some(prompts) = queue_items {
                dock.update(cx, |dock, cx| {
                    dock.set_items(queued_items(&prompts), cx);
                    dock.set_send_now_enabled(runs, cx);
                });
            }
        }
    }

    /// Closes an ephemeral side-question tab and stops/forgets its unlisted session.
    pub(super) fn close_side_question(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let Some(pos) = self
            .side_questions
            .sessions
            .iter()
            .position(|sq| sq.tab_id == tab_id)
        else {
            return;
        };
        let removed = self.side_questions.sessions.remove(pos);
        self.side_questions.selection.forget_side_question(tab_id);
        if let Some(session_id) = removed.session_id {
            self.session_calls.remove(&session_id);
            self.session_notices.remove(&session_id);
            self.chat_transcripts.remove(&session_id);
            self.chat_history_pending.remove(&session_id);
            if let Some(service) = self.service.clone() {
                service.unwatch_chat(&session_id);
                spawn_forget_side_question(service, session_id, cx);
            }
        }
        cx.notify();
    }

    /// The start page's "Open terminal": shows the Work panel and opens a terminal in `workspace`.
    pub(super) fn open_terminal(
        &mut self,
        workspace: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model.show_region(Region::WorkPanel);
        self.create_terminal(workspace, window, cx);
        cx.notify();
    }

    /// "Open in Work panel" (title bar): shows the Work panel with `terminal` of `workspace` selected, leaving the
    /// focus where it is.
    pub(super) fn open_session_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        let seen = self
            .store
            .read(cx)
            .state()
            .terminals
            .iter()
            .any(|item| item.id == terminal);
        self.pinned_session_terminals
            .insert(terminal.to_owned(), seen);
        self.model.show_region(Region::WorkPanel);
        self.reveal_terminal(workspace, terminal, cx);
    }

    /// `terminal.create` in `workspace`. The new terminal is selected and focused once the service
    /// answers; a refusal says why under the strip.
    ///
    /// The grid comes from the pane's measured size, which only a paint records. Until the Work
    /// panel has painted once, the create waits for that frame: a ConPTY that grows after its first
    /// draw leaves a gap under a TUI, so the terminal must open at the grid its pane will show.
    fn create_terminal(&mut self, workspace: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.service.is_none() {
            return;
        }
        if self.work_panel_size.get().is_some() {
            self.send_create(workspace, window, cx);
        } else {
            self.pane_waits += 1;
            self.await_pane(workspace, PANE_WAIT_FRAMES, window, cx);
        }
    }

    /// Runs on the next frame, before it draws: sends the create once the pane has a size, or once
    /// `frames` more frames have passed without one (the panel is hidden), which opens it at the fallback grid.
    fn await_pane(
        &mut self,
        workspace: String,
        frames: u8,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let shell = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                if shell.work_panel_size.get().is_some() || frames == 0 {
                    shell.pane_waits -= 1;
                    shell.send_create(workspace, window, cx);
                } else {
                    shell.await_pane(workspace, frames - 1, window, cx);
                }
                cx.notify();
            });
        });
    }

    /// `terminal.create` in `workspace` at the grid `work_panel_grid` gives now.
    fn send_create(&mut self, workspace: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (cols, rows) = self.work_panel_grid(cx);
        let shell_program = shell_setting(
            self.store
                .read(cx)
                .state()
                .config_value(TERMINAL_SHELL_KEY)
                .map(|config| &config.value),
        );
        let params = new_terminal_params(&workspace, cols, rows, shell_program);
        let window_handle = window.window_handle();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.create_terminal(params).await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.show_created_terminal(&workspace, answer, window, cx);
                });
            });
        })
        .detach();
    }

    /// The grid a new Work panel terminal opens at (`new_terminal_grid`): the grid its pane fits now, else the grid a
    /// Work panel pane last applied, else the fixed size.
    pub(super) fn work_panel_grid(&self, cx: &App) -> (u16, u16) {
        let measured = self.work_panel_size.get().and_then(|(width, height)| {
            let cell = grid_paint::cell_metrics(cx)?;
            Some(pane_grid(width, height, cell))
        });
        new_terminal_grid(measured, self.work_panel_applied)
    }

    /// Remembers the grid a Work panel pane applied, the fallback for a new terminal's grid.
    fn note_work_panel_grid(&mut self, cols: u16, rows: u16) {
        self.work_panel_applied = Some((cols, rows));
    }

    fn show_created_terminal(
        &mut self,
        workspace: &str,
        answer: Result<Terminal, Refusal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(terminal) => self.select_terminal(workspace, &terminal.id, window, cx),
            Err(refusal) => {
                self.terminal_notice =
                    Some(("The terminal did not open.".to_owned(), refusal.message()));
            }
        }
        cx.notify();
    }

    /// Selects `terminal` in `workspace`'s strip, attaches its view when it has none, and focuses
    /// its pane.
    pub(super) fn select_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_terminal(workspace, terminal, cx);
        if let Some(view) = self.terminal_views.get(terminal) {
            let focus = view.surface.read(cx).focus_handle().clone();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Selects `terminal` in `workspace`'s strip and attaches its view when it has none, without
    /// moving the focus. The tab shows once the store lists the terminal.
    pub(super) fn reveal_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        cx: &mut Context<Self>,
    ) {
        let (is_agent, seen) = {
            let state = self.store.read(cx).state();
            (
                is_agent_run_terminal(&state.agents, terminal),
                state.terminals.iter().any(|item| item.id == terminal),
            )
        };
        if is_agent {
            self.pinned_session_terminals
                .insert(terminal.to_owned(), seen);
        }
        self.side_questions.selection.clear_workspace(workspace);
        self.model.select_terminal(workspace, terminal);
        self.terminal_notice = None;
        if !self.terminal_views.contains_key(terminal) {
            self.attach_view(workspace, terminal, cx);
        }
        cx.notify();
    }

    /// Creates the view of `terminal` and starts following it through the bridge.
    pub(super) fn attach_view(&mut self, workspace: &str, terminal: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let shell = cx.entity().downgrade();
        // An agent run's exit is answered by its session view, so its pane offers no Restart.
        let restart = !is_agent_run_terminal(&self.store.read(cx).state().agents, terminal);
        let surface = new_surface(
            shell,
            service.clone(),
            workspace.to_owned(),
            terminal.to_owned(),
            restart,
            cx,
        );
        let (pane, id) = (surface.clone(), terminal.to_owned());
        let follow = cx.spawn(async move |this, cx| {
            follow_terminal(this, pane, service, id, cx).await;
        });
        self.terminal_views.insert(
            terminal.to_owned(),
            TerminalView {
                surface,
                _follow: follow,
                failure: None,
                failure_code: None,
            },
        );
    }

    /// The Work panel's strip asks for an action on one of its tabs (WorkPanelTabs.md).
    pub(super) fn work_action(
        &mut self,
        action: WorkTabsAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.model.current_workspace().map(str::to_owned) else {
            return;
        };
        let strip = self.workspace_work_strip(self.store.read(cx).state(), Some(&workspace));
        match action {
            WorkTabsAction::Select(index) => match strip.tabs.get(index) {
                Some(WorkStripTab::Terminal(tab)) => {
                    let terminal = tab.id.clone();
                    self.select_terminal(&workspace, &terminal, window, cx);
                }
                Some(WorkStripTab::SideQuestion(tab)) => {
                    let tab_id = tab.id.clone();
                    self.side_questions
                        .selection
                        .select_side_question(&workspace, &tab_id);
                    if let Some(sq) = self.side_questions.find(&tab_id) {
                        let composer = sq.composer.clone();
                        composer.update(cx, |composer, cx| composer.focus(window, cx));
                    }
                }
                Some(WorkStripTab::Swarm(tab)) => {
                    let mission_id = tab.mission_id.clone();
                    self.select_workspace_swarm_tab(&workspace, &mission_id, cx);
                }
                None => {}
            },
            WorkTabsAction::Close(index) => match strip.tabs.get(index) {
                Some(WorkStripTab::Terminal(tab)) => {
                    let attach_not_found = self
                        .terminal_views
                        .get(&tab.id)
                        .and_then(|view| view.failure_code.as_deref())
                        .is_some_and(is_terminal_gone_code);
                    if attach_not_found {
                        self.close_terminal(&tab.id, cx);
                    } else {
                        match close_step(tab.status) {
                            CloseStep::Forget => self.close_terminal(&tab.id, cx),
                            CloseStep::AskWhetherToStop => self.stop_prompt = Some(tab.id.clone()),
                        }
                    }
                }
                Some(WorkStripTab::SideQuestion(tab)) => {
                    let tab_id = tab.id.clone();
                    self.close_side_question(&tab_id, cx);
                }
                Some(WorkStripTab::Swarm(tab)) => {
                    let mission_id = tab.mission_id.clone();
                    self.close_workspace_swarm_tab(&workspace, &mission_id, cx);
                }
                None => {}
            },
            WorkTabsAction::Add => {
                self.open_work_add_menu(window, cx);
            }
            WorkTabsAction::New(WorkTabKind::Terminal) => {
                self.create_terminal(workspace, window, cx);
            }
            WorkTabsAction::New(_) | WorkTabsAction::Move { .. } => {}
        }
        cx.notify();
    }

    /// Opens the "+" menu of core Work panel tab kinds anchored at the pointer.
    fn open_work_add_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let connected = self.store.read(cx).state().connection.is_connected();
        let entries = work_add_menu_entries(&work_tab_unavailable(true, connected));
        self.open_menu(
            entries,
            super::workspace_dialogs::MenuTarget::WorkAdd(WorkTabKind::ALL.to_vec()),
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Removes local Work panel view, pin, selection, and notice state for a closed terminal.
    fn clear_closed_terminal(&mut self, terminal: &str) {
        self.terminal_views.remove(terminal);
        self.pinned_session_terminals.remove(terminal);
        self.model.forget_terminal(terminal);
        self.terminal_notice = None;
        if self.stop_prompt.as_deref() == Some(terminal) {
            self.stop_prompt = None;
        }
    }

    /// `terminal.close`: the process ends and the terminal is forgotten, so its tab and view go.
    fn close_terminal(&mut self, terminal: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let terminal = terminal.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.close_terminal(&terminal).await;
            let _ = shell.update(cx, |shell, cx| {
                match answer {
                    Ok(_) => {
                        shell.clear_closed_terminal(&terminal);
                    }
                    Err(refusal) if refusal.code().is_some_and(is_terminal_gone_code) => {
                        shell.clear_closed_terminal(&terminal);
                        shell.store.update(cx, |store, cx| {
                            store.apply(vec![StoreUpdate::TerminalGone(terminal.clone())], cx);
                        });
                    }
                    Err(refusal) => {
                        shell.terminal_notice =
                            Some(("The terminal did not close.".to_owned(), refusal.message()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The stop question's answer. "Stop process" closes the terminal; "Keep running" drops its
    /// view and leaves the process in the service.
    fn stop_prompt_answered(&mut self, stop: bool, cx: &mut Context<Self>) {
        let Some(terminal) = self.stop_prompt.take() else {
            return;
        };
        if stop {
            self.close_terminal(&terminal, cx);
        } else {
            self.terminal_views.remove(&terminal);
        }
        cx.notify();
    }

    /// Attaches again after a refused attach, from the pane's Retry.
    fn retry_terminal(
        &mut self,
        workspace: &str,
        terminal: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_views.remove(terminal);
        self.select_terminal(workspace, terminal, window, cx);
    }

    /// Attaches again after a refused attach, from a Retry that leaves the Work panel's selection alone.
    pub(super) fn retry_attach(&mut self, workspace: &str, terminal: &str, cx: &mut Context<Self>) {
        self.terminal_views.remove(terminal);
        self.attach_view(workspace, terminal, cx);
        cx.notify();
    }

    /// Drops the views of terminals the store no longer lists, and a stop question about one.
    pub(super) fn prune_terminal_views(&mut self, state: &StoreState) {
        // A session's terminal stays listed for its view, which the session answer can come before the store.
        let listed = |id: &str| {
            state.terminals.iter().any(|terminal| terminal.id == id)
                || state
                    .agents
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id))
        };
        self.terminal_views.retain(|id, _| listed(id));
        self.pinned_session_terminals.retain(|id, seen| {
            if state.terminals.iter().any(|terminal| terminal.id == *id) {
                *seen = true;
                true
            } else if *seen {
                false
            } else {
                state
                    .agents
                    .iter()
                    .any(|session| session.terminal_id.as_deref() == Some(id.as_str()))
            }
        });
        if self.stop_prompt.as_deref().is_some_and(|id| !listed(id)) {
            self.stop_prompt = None;
        }
    }
}

/// The element ids of a refused attach's banner, so each pane's banner keeps its own test ids.
#[derive(Clone, Copy)]
pub(super) struct AttachFailedIds {
    pub(super) selector: &'static str,
    pub(super) banner: &'static str,
    pub(super) retry: &'static str,
}

pub(super) const WORK_ATTACH_FAILED: AttachFailedIds = AttachFailedIds {
    selector: "work-attach-failed",
    banner: "work-attach-failed-banner",
    retry: "work-retry-attach",
};

pub(super) const SESSION_ATTACH_FAILED: AttachFailedIds = AttachFailedIds {
    selector: "session-attach-failed",
    banner: "session-attach-failed-banner",
    retry: "session-retry-attach",
};

/// The banner of a terminal whose attach was refused, with Retry; `retry` runs when the user asks again.
pub(super) fn attach_failed_banner(
    ids: AttachFailedIds,
    detail: String,
    retry: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .debug_selector(move || ids.selector.to_owned())
        .child(
            Banner::new(
                ids.banner,
                BannerVariant::Danger,
                "This terminal could not be shown.",
            )
            .detail(detail)
            .action(
                Button::new(ids.retry, "Retry")
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |window, cx| retry(window, cx)),
            ),
        )
        .into_any_element()
}

/// A pane for `terminal`: keys and resizes go to the service. With `restart`, the Restart of its exit row creates
/// a new terminal in the same workspace; an agent run has none, since its session view answers its exit.
fn new_surface(
    shell: WeakEntity<Shell>,
    service: ServiceHandle,
    workspace: String,
    terminal: String,
    restart: bool,
    cx: &mut App,
) -> Entity<TerminalSurface> {
    cx.new(|cx| {
        let (typing, typed_into) = (service.clone(), terminal.clone());
        let (sizing, sized) = (service, terminal);
        let noting = shell.clone();
        let surface = TerminalSurface::new(NEW_TERMINAL_COLS, NEW_TERMINAL_ROWS, cx)
            .on_input(move |bytes, _, _| typing.send_terminal_input(&typed_into, bytes.to_vec()))
            .on_resize(move |cols, rows, _, cx| {
                let known = noting
                    .update(cx, |shell, cx| {
                        shell.note_terminal_grid(&sized, cols, rows, cx);
                        shell.note_work_panel_grid(cols, rows);
                        // A pane that fits to the grid the service already reports needs no resize request.
                        shell.terminal_has_grid(&sized, cols, rows, cx)
                    })
                    .unwrap_or(false);
                if known {
                    return;
                }
                let (service, terminal) = (sizing.clone(), sized.clone());
                cx.spawn(async move |_| {
                    let _ = service.resize_terminal(&terminal, cols, rows).await;
                })
                .detach();
            });
        if !restart {
            return surface;
        }
        surface.on_restart(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.create_terminal(workspace.clone(), window, cx);
            });
        })
    })
}

/// Follows one terminal until its stream finishes, its view goes, or its attach is refused. A lost
/// link waits for the service to connect again, then attaches without an offset, which gives a
/// snapshot (0034). A gap in the output attaches again at once the same way.
async fn follow_terminal(
    this: WeakEntity<Shell>,
    surface: Entity<TerminalSurface>,
    service: ServiceHandle,
    terminal: String,
    cx: &mut AsyncApp,
) {
    let mut link = service.watch_connection();
    loop {
        if !wait_until_connected(&mut link).await {
            return;
        }
        // The pane forwards the replies its emulator owes the program, so it declares that it
        // answers the queries; the service then leaves them to it (decision 0036).
        let params = AttachRole::AnswersQueries.attach_params(&terminal, None);
        let mut stream = match service.attach_terminal(params).await {
            Ok(stream) => stream,
            // The call met a link that was not up. Ask again only after the link changes, so a
            // stale "connected" never turns into a loop of refused calls.
            Err(Refusal::Unavailable { .. }) => {
                if link.changed().await.is_err() {
                    return;
                }
                continue;
            }
            Err(refusal) => {
                refuse_view(&this, &terminal, &refusal, cx);
                return;
            }
        };
        let flow = read_attach(&mut stream, &this, &surface, &service, &terminal, cx).await;
        if matches!(flow, Flow::Done) {
            return;
        }
    }
}

/// Reads one attach until it ends. Its updates feed the pane; the replies they owe go back to the
/// terminal as input.
async fn read_attach(
    stream: &mut TerminalStream,
    this: &WeakEntity<Shell>,
    surface: &Entity<TerminalSurface>,
    service: &ServiceHandle,
    terminal: &str,
    cx: &mut AsyncApp,
) -> Flow {
    while let Some(item) = stream.next().await {
        match item {
            TerminalStreamItem::Update(update) => {
                if let Step::Reattach = apply_update(surface, service, terminal, &update, cx) {
                    return Flow::Attach;
                }
            }
            TerminalStreamItem::Ended(
                StreamEnd::Lost | StreamEnd::Failed(Refusal::Unavailable { .. }),
            ) => return Flow::Attach,
            TerminalStreamItem::Ended(StreamEnd::Finished) => return Flow::Done,
            TerminalStreamItem::Ended(StreamEnd::Failed(refusal)) => {
                refuse_view(this, terminal, &refusal, cx);
                return Flow::Done;
            }
        }
    }
    Flow::Done
}

/// Feeds one attach update to the pane, then forwards the replies it owes the program to the terminal.
pub(super) fn apply_update(
    surface: &Entity<TerminalSurface>,
    service: &ServiceHandle,
    terminal: &str,
    update: &AttachUpdate,
    cx: &mut AsyncApp,
) -> Step {
    apply_update_with(surface, update, cx, |replies| {
        service.send_terminal_input(terminal, replies);
    })
}

/// Feeds one attach update to the pane, then hands the replies it owes the program to `input`: the service's terminal
/// for a local attach, a paired host's for a remote one.
pub(super) fn apply_update_with(
    surface: &Entity<TerminalSurface>,
    update: &AttachUpdate,
    cx: &mut AsyncApp,
    input: impl FnOnce(Vec<u8>),
) -> Step {
    surface.update(cx, |view, cx| {
        let step = feed_update(view, update, cx);
        forward_replies(view, input);
        step
    })
}

fn feed_update(
    view: &mut TerminalSurface,
    update: &AttachUpdate,
    cx: &mut gpui::Context<TerminalSurface>,
) -> Step {
    for event in feed_events(update) {
        match view.apply(event, cx) {
            Ok(FeedOutcome::Gap { .. }) | Err(_) => return Step::Reattach,
            Ok(FeedOutcome::Applied | FeedOutcome::Skipped) => {}
        }
    }
    Step::Continue
}

/// Sends the replies the emulator owes the program to the terminal as input (decision 0034). Every
/// attach passes its replies through here, so the declaration that this client answers the
/// program's queries goes in one place once the service asks for it.
fn forward_replies(view: &mut TerminalSurface, input: impl FnOnce(Vec<u8>)) {
    let replies = view.take_replies();
    if !replies.is_empty() {
        input(replies);
    }
}

/// Shows why a terminal's attach was refused, with Retry, until the user tries again.
fn refuse_view(this: &WeakEntity<Shell>, terminal: &str, refusal: &Refusal, cx: &mut AsyncApp) {
    let detail = refusal.message();
    let code = refusal.code().map(str::to_owned);
    let _ = this.update(cx, |shell, cx| {
        if let Some(view) = shell.terminal_views.get_mut(terminal) {
            view.failure = Some(detail);
            view.failure_code = code;
        }
        cx.notify();
    });
}

/// Waits until the link to the service is connected. False once the bridge has stopped for good.
pub(super) async fn wait_until_connected(link: &mut watch::Receiver<ConnectionState>) -> bool {
    loop {
        if link.borrow_and_update().is_connected() {
            return true;
        }
        if link.changed().await.is_err() {
            return false;
        }
    }
}

/// The Work panel's body: a notice, the strip (or its empty state), and the selected tab's body.
pub(super) fn work_panel(frame: WorkFrame, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let WorkFrame {
        shell,
        tabs,
        selected,
        unavailable,
        body,
        notice,
    } = frame;
    let has_tabs = !tabs.is_empty();
    let strip_shell = shell.clone();
    let strip = unavailable.into_iter().fold(
        WorkPanelTabs::new("work-panel-tabs", tabs)
            .selected(selected)
            .on_action(move |action, window, cx| {
                let _ = strip_shell.update(cx, |shell, cx| shell.work_action(action, window, cx));
            }),
        |strip, (kind, reason)| strip.unavailable(kind, reason),
    );
    let mut column = div().flex_1().min_h_0().min_w_0().flex().flex_col();
    if let Some((title, detail)) = notice {
        column = column.child(
            div()
                .debug_selector(|| "work-panel-notice".to_owned())
                .child(
                    Banner::new("work-panel-notice-banner", BannerVariant::Danger, title)
                        .detail(detail),
                ),
        );
    }
    // While a new terminal waits for its pane, the strip's row is blank so the pane's probe lands where the
    // first terminal's pane will be.
    let measuring = matches!(body, WorkBody::Measuring { .. });
    column = if measuring {
        column.child(div().flex_none().h(px(SIZE_CONTROL_DEFAULT)))
    } else if has_tabs {
        column.child(div().flex_none().child(strip))
    } else {
        column.child(div().flex_1().min_h_0().child(strip))
    };
    if has_tabs || measuring {
        column = column.child(body_element(body, &shell, &theme, cx));
    }
    column.into_any_element()
}

/// The selected tab's body. A terminal with a view shows its pane; one without shows the note
/// that it runs on, with "Show terminal" to attach it.
fn body_element(
    body: WorkBody,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
    cx: &mut App,
) -> AnyElement {
    let pane = div().flex_1().min_h_0().min_w_0().flex().flex_col();
    match body {
        WorkBody::Empty => pane.into_any_element(),
        WorkBody::Measuring { size } => pane.child(measured_pane(size, div())).into_any_element(),
        WorkBody::ShownInSession { size } => pane
            .child(measured_pane(
                size,
                div()
                    .debug_selector(|| "work-shown-in-session".to_owned())
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SPACE_4))
                    .text_style(TYPE_BODY_SM)
                    .text_color(theme.palette.text.tertiary)
                    .child("This terminal is shown in the active session view."),
            ))
            .into_any_element(),
        WorkBody::Detached {
            workspace,
            terminal,
            text,
            banner,
        } => {
            let show = shell.clone();
            pane.when_some(banner, |pane, message| {
                pane.child(unreachable_banner(message))
            })
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(theme.palette.text.tertiary)
                            .child(text),
                    )
                    .child(
                        Button::new("work-show-terminal", "Show terminal")
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |window, cx| {
                                let _ = show.update(cx, |shell, cx| {
                                    shell.select_terminal(&workspace, &terminal, window, cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
        }
        WorkBody::Pane {
            workspace,
            terminal,
            surface,
            banner,
            failure,
            size,
        } => {
            let retry = shell.clone();
            let pane = pane.when_some(banner, |pane, message| {
                pane.child(unreachable_banner(message))
            });
            match failure {
                Some(detail) => pane
                    .child(attach_failed_banner(
                        WORK_ATTACH_FAILED,
                        detail,
                        move |window, cx| {
                            let _ = retry.update(cx, |shell, cx| {
                                shell.retry_terminal(&workspace, &terminal, window, cx);
                            });
                        },
                    ))
                    .into_any_element(),
                None => pane.child(measured_pane(size, surface)).into_any_element(),
            }
        }
        WorkBody::SideQuestion(sq) => side_question_body(*sq, shell, theme),
        WorkBody::Swarm {
            mission_id,
            coordinator_session_id,
        } => shell
            .update(cx, |shell, cx| {
                shell.render_workspace_swarm_panel(&mission_id, &coordinator_session_id, cx)
            })
            .unwrap_or_else(|_| pane.into_any_element()),
    }
}

/// Stops and forgets an ephemeral side-question session via `agent_forget` (with `agent_stop` fallback).
fn spawn_forget_side_question(service: ServiceHandle, session_id: String, cx: &mut Context<Shell>) {
    cx.spawn(async move |_, _| {
        let answer = service
            .agent_forget(ForgetSessionParams {
                session: session_id.clone(),
                remove_workspace: false,
                force: false,
                stop_if_running: true,
            })
            .await;
        if answer.is_err() {
            let _ = service.agent_stop(&session_id).await;
        }
    })
    .detach();
}

/// Truncates `text` to at most `max_bytes` on a valid UTF-8 character boundary.
fn truncate_utf8_bytes(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Builds a bounded read-only context block containing recent main-session messages plus the selected excerpt.
pub(super) fn build_side_question_context(
    transcript: Option<&ChatTranscript>,
    speaker: &str,
    excerpt: &str,
) -> String {
    let mut recent: Vec<String> = Vec::new();
    if let Some(transcript) = transcript {
        let mut collected: Vec<(&'static str, String)> = Vec::new();
        for item in transcript.items().iter().rev() {
            let entry = match &item.body {
                ChatItemBody::UserMessage { text, .. } if !text.trim().is_empty() => Some((
                    "User",
                    clamp_preview(text, 4, SIDE_QUESTION_MESSAGE_MAX_CHARS),
                )),
                ChatItemBody::AssistantMessage { text, .. } if !text.trim().is_empty() => Some((
                    "Assistant",
                    clamp_preview(text, 4, SIDE_QUESTION_MESSAGE_MAX_CHARS),
                )),
                _ => None,
            };
            if let Some(entry) = entry {
                collected.push(entry);
                if collected.len() >= SIDE_QUESTION_RECENT_MESSAGES {
                    break;
                }
            }
        }
        collected.reverse();
        for (role, text) in collected {
            recent.push(format!("- {role}: {text}"));
        }
    }

    let bounded_excerpt = clamp_preview(excerpt, 12, SIDE_QUESTION_EXCERPT_MAX_CHARS);
    let mut prompt = String::from(
        "You are answering a read-only ephemeral side question about a separate main conversation.\n\
         Do not edit files, run mutating commands, or modify the workspace. Answer concisely based on the context below.\n",
    );
    if !recent.is_empty() {
        prompt.push_str("\nRecent main conversation context:\n");
        for line in recent {
            prompt.push_str(&line);
            prompt.push('\n');
        }
    }
    prompt.push_str(&format!(
        "\nSelected excerpt (from {speaker}):\n{bounded_excerpt}"
    ));
    if prompt.len() > SIDE_QUESTION_PROMPT_MAX_BYTES {
        let trimmed = truncate_utf8_bytes(&prompt, SIDE_QUESTION_PROMPT_MAX_BYTES);
        return trimmed.to_owned();
    }
    prompt
}

fn side_question_body(
    sq: SideQuestionFrame,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let tab_id = sq.tab_id.clone();
    let context_banner = div()
        .debug_selector(|| "work-side-question-context".to_owned())
        .flex_none()
        .flex()
        .items_stretch()
        .gap(px(SPACE_2))
        .mx(px(SPACE_3))
        .mt(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .bg(p.surface.raised)
        .border_1()
        .border_color(p.border.subtle)
        .child(
            div()
                .w(px(3.0))
                .flex_none()
                .rounded(px(RADIUS_FULL))
                .bg(p.accent.default),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.accent.fg)
                                .child(sq.excerpt_speaker),
                        )
                        .child(Badge::tag("Side question").tone(BadgeTone::Info)),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(sq.excerpt_preview),
                ),
        );

    let host = sq
        .host_unreachable
        .then(|| SharedString::from(sq.host_label));
    let transcript_el = if sq.starting && sq.rows.is_empty() {
        div()
            .debug_selector(|| "work-side-question-starting".to_owned())
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .px(px(SPACE_4))
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.tertiary)
            .child("Starting side question…")
            .into_any_element()
    } else {
        let mut view =
            TranscriptView::new(format!("work-side-question-transcript-{tab_id}"), sq.rows)
                .assistant_name(sq.assistant_name)
                .host_unreachable(host);
        if let Some(session_id) = sq.session_id {
            let answers = shell.clone();
            let older = shell.clone();
            let for_answers = session_id.clone();
            view = view
                .on_action(move |action, window, cx| match action {
                    TranscriptAction::Answer { .. } | TranscriptAction::Secret { .. } => {
                        let _ = answers.update(cx, |shell, cx| {
                            shell.answer_transcript(&for_answers, action, window, cx)
                        });
                    }
                    TranscriptAction::Reply { .. } | TranscriptAction::SideQuestion { .. } => {}
                })
                .on_reach_top(move |_, cx| {
                    let _ = older.update(cx, |shell, cx| shell.load_older_chat(&session_id, cx));
                });
        }
        div().flex_1().min_h_0().child(view).into_any_element()
    };

    div()
        .debug_selector(move || format!("work-side-question-{tab_id}"))
        .flex_1()
        .min_h_0()
        .min_w_0()
        .flex()
        .flex_col()
        .child(context_banner)
        .when_some(sq.notice, |col, notice| {
            col.child(
                div()
                    .debug_selector(|| "work-side-question-notice".to_owned())
                    .flex_none()
                    .px(px(SPACE_3))
                    .pt(px(SPACE_2))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.status.danger_fg)
                    .child(notice),
            )
        })
        .child(transcript_el)
        .when_some(sq.queue, |col, dock| {
            col.child(
                div()
                    .debug_selector(|| "work-side-question-queue".to_owned())
                    .flex_none()
                    .px(px(SPACE_2))
                    .pb(px(SPACE_1))
                    .child(dock),
            )
        })
        .child(
            div()
                .debug_selector(|| "work-side-question-composer".to_owned())
                .flex_none()
                .px(px(SPACE_2))
                .pb(px(SPACE_2))
                .child(sq.composer),
        )
        .into_any_element()
}

/// A terminal's pane: `content`, over a probe that records the pane's size as it paints (the probe takes no room).
fn measured_pane(
    size: Rc<Cell<Option<(f32, f32)>>>,
    content: impl IntoElement,
) -> impl IntoElement {
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), _, _| {
                    size.set(Some((
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    )));
                },
            )
            .absolute()
            .size_full(),
        )
        .child(content)
}

/// The banner of a terminal whose host cannot be reached: it may still run, and it never says it
/// ended.
fn unreachable_banner(message: &'static str) -> impl IntoElement {
    div()
        .debug_selector(|| "work-unreachable".to_owned())
        .child(Banner::new(
            "work-unreachable-banner",
            BannerVariant::Unreachable,
            message,
        ))
}

/// The unavailable Work panel tab kinds and the reason each is disabled.
fn work_tab_unavailable(has_workspace: bool, connected: bool) -> Vec<(WorkTabKind, &'static str)> {
    let mut unavailable = Vec::new();
    if let Some(reason) = terminal_unavailable(has_workspace, connected) {
        unavailable.push((WorkTabKind::Terminal, reason));
    }
    unavailable.extend([
        (WorkTabKind::Browser, BROWSER_LATER),
        (WorkTabKind::Markdown, MARKDOWN_LATER),
        (WorkTabKind::MobileEmulator, MOBILE_LATER),
    ]);
    unavailable
}

/// Builds the "+" menu rows in `WorkTabKind::ALL` order, disabling any unavailable kinds with their reason.
pub(super) fn work_add_menu_entries(unavailable: &[(WorkTabKind, &'static str)]) -> Vec<MenuEntry> {
    WorkTabKind::ALL
        .iter()
        .map(|&kind| {
            let mut item = MenuItem::new(kind.label()).icon(kind.icon());
            if let Some((_, reason)) = unavailable.iter().find(|(k, _)| *k == kind) {
                item = item.disabled(*reason);
            }
            MenuEntry::from(item)
        })
        .collect()
}

/// The question before closing a terminal that may still run (X-DLG-01, D-TM-04).
pub(super) fn stop_dialog(shell: &WeakEntity<Shell>, cx: &App) -> Dialog {
    let theme = *cx.theme();
    let (stop, keep) = (shell.clone(), shell.clone());
    Dialog::new("stop-terminal", "Stop the process or keep it running?")
        .variant(DialogVariant::Destructive)
        .open(true)
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .child(
                    "Process still running. Keep running hides this view; the process goes on \
                     and its tab stays in the strip.",
                ),
        )
        .action("Stop process")
        .cancel_label("Keep running")
        .on_action(move |_, cx| {
            let _ = stop.update(cx, |shell, cx| shell.stop_prompt_answered(true, cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = keep.update(cx, |shell, cx| shell.stop_prompt_answered(false, cx));
        })
}
