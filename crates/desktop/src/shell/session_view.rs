//! The session view on the Canvas (ws-session, D-AG-03): the open session's header, its live terminal, attached
//! through the same view the Work panel uses, and the composer under it. The composer types the next message
//! into the session, stops a running agent and resumes an ended session, all through the service. When the service
//! keeps a prompt queue (decision 0084), Send while the agent is busy queues the text, and the dock above the
//! composer draws the session's queue from the store.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, InteractiveElement, SharedString, Subscription,
    WeakEntity, Window, div, px,
};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    AgentKind, AgentModeSet, AgentPromptParams, AgentQueueEditParams, AgentQueueParams,
    AgentSession, AgentSetModeParams, PromptAttachment, QueuedPrompt,
};
use massorca_protocol::methods::chat::{
    self, ApprovalDecision, ApprovalScope, ApprovalState, ChatAnnotationComment,
    ChatApprovalAnswerParams, ChatHistoryParams, ChatItem, ChatItemBody, ChatReplyRef, RunType,
};
use massorca_protocol::methods::orchestration::{
    DispatchStatus, GateStatus, GateType, OrchestrationRole, PauseReason, RunPhase,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspace_swarm::{
    WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
};
use massorca_ui::components::agent_status::{
    AgentState as GlyphState, AgentStatus, AgentStatusSize,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::composer::{
    Composer, ComposerEvent, ElementAnnotation, policy::compose_prompt_with_annotations,
};
use massorca_ui::components::model_picker::frame_interval::{
    FrameIntervalSink, FrameIntervalSummary,
};
use massorca_ui::components::model_picker::{Choice, PickerState};
use massorca_ui::components::queued_message::{QueuedMessages, QueuedMessagesEvent};
use massorca_ui::components::secret_request_card::SecretState;
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::task_list::{TaskList, TaskListData, TaskListPresentation};
use massorca_ui::components::terminal_surface::TerminalSurface;
use massorca_ui::components::toast::{ToastKind, ToastSpec, Toasts};
use massorca_ui::components::transcript::{
    ApprovalAnswer, QuoteBannerProps, TranscriptAction, TranscriptRow, TranscriptView,
    clamp_preview, quote_banner_view,
};
use massorca_ui::components::work_panel_tabs::WorkTabKind;
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, RADIUS_2XL, SIZE_TOOLBAR, SPACE_2, SPACE_3, SPACE_4, TYPE_BODY_SM,
    TYPE_BODY_STRONG, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled};

use super::Shell;
use super::remote_session_view::RemoteSessionFrame;
use super::session_child_wait::{ChildWaitStrip, child_wait_strip};
use super::session_summary::resolve_session_checklist;
use super::sidebar_rows::glyph_state;
use super::transcript_rows::{QuestionTracking, summarize_answer, transcript_rows_for_session};
use super::work_panel::{SESSION_ATTACH_FAILED, attach_failed_banner};
use super::work_panel_editor::reveal_path_in_file_explorer;
use crate::model::agent_queue::{prompt_id, queued_items, send_now_path, sends_live};
use crate::model::agent_sessions::{
    SessionStateContext, agent_of_kind, session_state, session_state_with_context,
    session_turn_busy, teamwork_has_active_dispatches,
};
use crate::model::canvas::Canvas;
use crate::model::chat_transcript::ChatTranscript;
use crate::model::pairing::now_ms;
use crate::model::parent_wait::{child_wait, elapsed_words};
use crate::model::permission_modes::{SessionModes, mode_to_set, session_modes};
use crate::model::remote_sessions::host_label_of_session;
use crate::model::session_ended::{
    ENDED, ENDED_NOT_RESUMABLE, START_NEW, can_resume, ended_offer, refusal_says_conversation_gone,
    screen_says_conversation_gone,
};
use crate::model::shell::AgentState;
use crate::model::start_page::{VOICE_LATER, start_again_params};
use crate::model::transcript_secret_cards::SecretCard;
use crate::service::{Refusal, ServiceHandle, StoreUpdate, TeamworkSnapshot};

/// What the composer of a session waits for. A session has at most one call in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SessionCall {
    /// A prompt is being typed into the session.
    Sending,
    /// A prompt is being queued behind the busy agent.
    Queueing,
    /// The session's run is being stopped.
    Stopping,
    /// The ended session is starting a new run.
    Resuming,
    /// A new session is starting in place of the ended one, in the same workspace with the same agent.
    Starting,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct PendingSessionQuote {
    pub(super) message_id: String,
    pub(super) author: String,
    pub(super) preview: String,
    pub(super) is_excerpt: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct SessionChatContext {
    reply: Option<PendingSessionQuote>,
    jump_request: Option<(u64, SharedString)>,
    jump_gen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TranscriptCacheKey {
    chat_revision: Option<u64>,
    session_working: bool,
    secrets_fingerprint: u64,
    question_state_fingerprint: u64,
    swarm_revision: u64,
    teamwork_revision: u64,
    workspace_path: Option<String>,
}

#[derive(Clone, Debug)]
struct CachedTranscriptFrame {
    key: TranscriptCacheKey,
    rows: Option<Rc<Vec<TranscriptRow>>>,
    task_list: Option<TaskListData>,
    #[cfg(test)]
    builds: u64,
}

/// A session's composer and queue dock as the Shell keeps them, with the subscriptions that turn their events into
/// calls.
#[derive(Debug)]
pub(super) struct SessionComposer {
    pub entity: Entity<Composer>,
    pub dock: Entity<QueuedMessages>,
    /// Whether the composer was built to queue; it is built again when the service's answer changes.
    queueing: bool,
    chat_context: Rc<RefCell<Option<WeakEntity<SessionChatContext>>>>,
    attachments: Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>,
    transcript_cache: Option<CachedTranscriptFrame>,
    _events: Subscription,
    _dock_events: Subscription,
}

/// The header's mode chip of a session: a select over the kind's modes, kept while the kind lists the same names.
#[derive(Debug)]
pub(super) struct SessionModeChip {
    pub entity: Entity<SelectView>,
    pub(super) names: Vec<String>,
    _events: Subscription,
}

const SENDING: &str = "Sending…";
const QUEUEING: &str = "Queueing…";
const RESUMING: &str = "Resuming…";
const STARTING: &str = "Starting…";
pub(super) const SESSION_REPLY_PREVIEW_MAX_LINES: usize = 3;
pub(super) const SESSION_REPLY_PREVIEW_MAX_CHARS: usize = 180;

/// Whether a session runs in its terminal alone, with no composer (owner request 2026-11-24). A session whose `run` is
/// `chat` opens the transcript view instead; an absent or unknown run is a terminal session (decision 0101, D2).
pub(super) fn is_terminal_arm(session: &AgentSession) -> bool {
    session.run != RunType::Chat
}

/// Whether a session's run is live: its terminal runs, or may still, so it can be stopped.
fn is_live(session: &AgentSession) -> bool {
    matches!(
        session.execution.state,
        TerminalState::Live | TerminalState::Unverifiable
    )
}

/// What the composer of a session shows: whether the agent runs, why sending is off, and whether Resume is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ComposerTerms {
    /// The agent runs or waits for the person, so the primary button stops it.
    pub busy: bool,
    /// Why sending is off. The text is read-only while a reason is shown.
    pub reason: Option<&'static str>,
    /// An ended session of a kind that can resume offers Resume beside its reason.
    pub resume: bool,
    /// A message sent now reaches the working agent at once without stopping it (decision 0263): Send forces it in
    /// instead of queueing it.
    pub live: bool,
}

/// The composer's terms for `session`, given whether its kind can resume and the call it has in flight.
pub(super) fn composer_terms(
    session: &AgentSession,
    resumable: bool,
    call: Option<SessionCall>,
) -> ComposerTerms {
    let busy = session_turn_busy(session);
    let ended = session.execution.state == TerminalState::Exited;
    let (reason, resume) = match call {
        Some(SessionCall::Sending) => (Some(SENDING), false),
        Some(SessionCall::Queueing) => (Some(QUEUEING), false),
        Some(SessionCall::Resuming) => (Some(RESUMING), false),
        Some(SessionCall::Starting) => (Some(STARTING), false),
        _ if !ended => (None, false),
        _ if resumable => (Some(ENDED), true),
        _ => (Some(ENDED_NOT_RESUMABLE), false),
    };
    ComposerTerms {
        busy,
        reason,
        resume,
        live: sends_live(session),
    }
}

/// The bar of an ended terminal-arm session: its reason and the one action its state offers.
pub(super) struct EndedFrame {
    pub reason: String,
    pub resume: bool,
    pub start_new: bool,
    /// A call is in flight, or the service is not connected: the actions wait.
    pub busy: bool,
}

/// A compact Swarm mission link shown in chat so clicking it opens the Swarm tab in the Work panel.
pub(super) struct SessionSwarmLink {
    pub workspace_id: String,
    pub mission_id: String,
    pub title: String,
    pub status_label: &'static str,
    pub status_tone: BadgeTone,
}

/// The newest Teamwork Run invoked from this session, even after Orchestrator rotation.
pub(super) struct SessionTeamworkLink {
    pub(super) workspace_id: String,
    pub(super) run_id: String,
    pub(super) title: String,
    pub(super) status: GlyphState,
    pub(super) status_label: String,
    pub(super) status_tone: BadgeTone,
    pub(super) pending_gates: usize,
}

/// Actionable inline pending Decision Gate rendered above the composer for the session's
/// prioritized Teamwork Run.
pub(super) struct SessionTeamworkGate {
    pub(super) workspace_id: String,
    pub(super) run_id: String,
    pub(super) gate_id: String,
    pub(super) gate_type: GateType,
    pub(super) title: String,
    pub(super) body_preview: String,
    pub(super) options: Vec<String>,
    pub(super) busy: bool,
}

pub(super) fn teamwork_strip_status(
    snapshot: &TeamworkSnapshot,
) -> (GlyphState, String, BadgeTone) {
    let phase = snapshot.run.phase.unwrap_or_default();
    if snapshot.pending_gates_count() > 0 || phase == RunPhase::AwaitingPlanApproval {
        return (
            GlyphState::Waiting,
            "Waiting on approval".to_owned(),
            BadgeTone::Warning,
        );
    }
    if matches!(phase, RunPhase::Planning | RunPhase::Running)
        || teamwork_has_active_dispatches(snapshot)
    {
        let active_workers = snapshot
            .dispatches
            .iter()
            .filter(|dispatch| {
                dispatch.role != OrchestrationRole::Orchestrator
                    && matches!(
                        dispatch.status,
                        DispatchStatus::Starting | DispatchStatus::Running
                    )
            })
            .count();
        let label = match active_workers {
            1 => "1 worker running".to_owned(),
            n if n > 1 => format!("{n} workers running"),
            _ if phase == RunPhase::Planning => "Planning…".to_owned(),
            _ => "Working…".to_owned(),
        };
        return (GlyphState::Running, label, BadgeTone::Accent);
    }
    match phase {
        RunPhase::Completed => (GlyphState::Done, "Completed".to_owned(), BadgeTone::Success),
        RunPhase::Failed => (GlyphState::Error, "Failed".to_owned(), BadgeTone::Danger),
        RunPhase::Cancelled => (GlyphState::Idle, "Cancelled".to_owned(), BadgeTone::Neutral),
        RunPhase::Paused | RunPhase::Unknown => {
            let (label, tone) =
                super::work_panel_teamwork::phase_badge(phase, snapshot.run.pause_reason);
            (GlyphState::Idle, label, tone)
        }
        RunPhase::Planning | RunPhase::AwaitingPlanApproval | RunPhase::Running => unreachable!(),
    }
}

/// What the session view draws: the header's facts, the terminal's pane or the refusal of its attach, the refusal of
/// the last stop or resume, and the composer.
pub(super) struct SessionFrame {
    pub title: String,
    pub kind: String,
    pub status: GlyphState,
    pub workspace: String,
    /// The session's terminal; a session without one shows its header only.
    pub terminal: Option<String>,
    pub surface: Option<Entity<TerminalSurface>>,
    pub failure: Option<String>,
    /// Why the last stop or resume of the session was refused.
    pub notice: Option<String>,
    /// The header's Stop for a live run the composer does not stop, and whether a call in flight holds it.
    pub stop_aside: Option<bool>,
    /// A terminal-arm session has no composer: its header names the arm and carries the mode chip instead.
    pub terminal_arm: bool,
    /// The ended session's bar, when the session has ended in the terminal arm.
    pub ended: Option<EndedFrame>,
    pub mode_chip: Option<Entity<SelectView>>,
    /// The caption after the mode chip, such as "Requested" or "Next resume: Plan".
    pub mode_note: Option<String>,
    pub composer: Entity<Composer>,
    /// The strip above the composer while a child writes in this session's own worktree (decision 0170).
    pub child_wait: Option<ChildWaitStrip>,
    /// The session's queue dock, while the service keeps a queue and it holds a prompt.
    pub queue: Option<Entity<QueuedMessages>>,
    pub shell: WeakEntity<Shell>,
    /// The open session's id, for the header's Delegate and Stop.
    pub session: String,
    /// Whether the header offers Delegate: a service is connected and the session's run has not ended.
    pub can_delegate: bool,
    /// Whether the service cannot be reached, so a chat's answers would not reach the agent.
    pub host_unreachable: bool,
    /// The host that runs the session, by name: the paired host that lists it, else "this PC".
    pub host_label: String,
    /// A chat session's transcript rows; a session with rows shows them in place of the terminal.
    pub transcript: Option<Rc<Vec<TranscriptRow>>>,
    /// Active or recent Workspace Swarm mission link for this session.
    pub swarm_link: Option<SessionSwarmLink>,
    pub teamwork_link: Option<SessionTeamworkLink>,
    pub teamwork_pending_gates: Vec<SessionTeamworkGate>,
    /// Resolved session checklist rendered as a collapsible `TaskList` above the composer.
    pub task_list: Option<TaskListData>,
    /// The agent is at work: a task in progress turns a spinner in the task list.
    pub working: bool,
    /// Agent descriptions `(kind_id, description)` passed through to inline mention pills.
    pub agent_descriptions: Vec<(String, String)>,
    /// Per-window quote and side-question state bound via `window.use_keyed_state` in `session_page`.
    pub chat_context: Rc<RefCell<Option<WeakEntity<SessionChatContext>>>>,
}

/// The height of the session view's header, the band above the terminal's pane (`start_grid` fits the pane below it).
pub(super) const SESSION_HEADER_HEIGHT: f32 = SIZE_TOOLBAR;

struct TranscriptBodyProps<'a> {
    rows: Rc<Vec<TranscriptRow>>,
    shell: &'a WeakEntity<Shell>,
    session: &'a str,
    assistant_name: &'a str,
    agent_descriptions: Vec<(String, String)>,
    host_unreachable: bool,
    host_label: &'a str,
    jump_to: Option<(u64, SharedString)>,
}

/// A chat session's body: its transcript, whose answers go to the shell's answer hook and whose top asks for the
/// older page.
fn transcript_body(props: TranscriptBodyProps<'_>) -> AnyElement {
    let TranscriptBodyProps {
        rows,
        shell,
        session,
        assistant_name,
        agent_descriptions,
        host_unreachable,
        host_label,
        jump_to,
    } = props;
    let (answers, older, session) = (shell.clone(), shell.clone(), session.to_owned());
    let host = host_unreachable.then(|| SharedString::from(host_label.to_owned()));
    let for_answers = session.clone();
    let view = TranscriptView::new(format!("session-transcript-{session}"), rows)
        .assistant_name(assistant_name.to_owned())
        .agent_descriptions(agent_descriptions)
        .host_unreachable(host)
        .jump_to(jump_to)
        .on_action(move |action, window, cx| {
            let _ = answers.update(cx, |shell, cx| {
                shell.answer_transcript(&for_answers, action, window, cx)
            });
        })
        .on_reach_top(move |_, cx| {
            let _ = older.update(cx, |shell, cx| shell.load_older_chat(&session, cx));
        });
    div().flex_1().min_h_0().child(view).into_any_element()
}

/// Writes the effort bar's frame intervals to the desktop log while `MASSORCA_DEBUG_FRAME_INTERVAL=1` is set.
fn install_frame_interval_log(cx: &mut App) {
    if cx.has_global::<FrameIntervalSink>() {
        return;
    }
    let log = |summary: FrameIntervalSummary| tracing::info!("{}", summary);
    cx.set_global(FrameIntervalSink(Rc::new(log)));
}

#[derive(IntoElement)]
struct SessionPageView {
    frame: SessionFrame,
}

/// The session view: its header, then the terminal's pane, or the refusal of its attach with Retry, then the notice of
/// a refused stop or resume, and the composer.
pub(super) fn session_page(frame: SessionFrame, cx: &mut App) -> AnyElement {
    install_frame_interval_log(cx);
    SessionPageView { frame }.into_any_element()
}

fn session_teamwork_gate_callout(
    gate: SessionTeamworkGate,
    shell: WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    let gate_id = gate.gate_id;
    let run_id = gate.run_id;
    let workspace_id = gate.workspace_id;
    let busy = gate.busy;
    let badge_label = super::work_panel_teamwork::gate_type_label(gate.gate_type);

    let mut actions = div().flex().flex_wrap().items_center().gap(px(SPACE_2));

    if gate.gate_type == GateType::Ask {
        for (idx, option) in gate.options.into_iter().enumerate() {
            let sh = shell.clone();
            let rid = run_id.clone();
            let gid = gate_id.clone();
            let opt = option.clone();
            actions = actions.child(
                Button::new(format!("session-tw-gate-{gate_id}-opt-{idx}"), option)
                    .size(ButtonSize::Compact)
                    .variant(if idx == 0 {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .disabled(busy)
                    .on_click(move |window, cx| {
                        let _ = sh.update(cx, |s, cx| {
                            s.teamwork_resolve_gate(
                                &rid,
                                &gid,
                                GateStatus::Resolved,
                                Some(opt.clone()),
                                window,
                                cx,
                            );
                        });
                    }),
            );
        }
    } else {
        let sh_app = shell.clone();
        let rid_app = run_id.clone();
        let gid_app = gate_id.clone();
        actions = actions.child(
            Button::new(format!("session-tw-gate-{gate_id}-approve"), "Approve")
                .size(ButtonSize::Compact)
                .variant(ButtonVariant::Primary)
                .disabled(busy)
                .on_click(move |window, cx| {
                    let _ = sh_app.update(cx, |s, cx| {
                        s.teamwork_resolve_gate(
                            &rid_app,
                            &gid_app,
                            GateStatus::Approved,
                            Some("approved".to_owned()),
                            window,
                            cx,
                        );
                    });
                }),
        );

        let sh_rej = shell.clone();
        let rid_rej = run_id.clone();
        let gid_rej = gate_id.clone();
        actions = actions.child(
            Button::new(format!("session-tw-gate-{gate_id}-reject"), "Reject")
                .size(ButtonSize::Compact)
                .variant(ButtonVariant::DangerGhost)
                .disabled(busy)
                .on_click(move |window, cx| {
                    let _ = sh_rej.update(cx, |s, cx| {
                        s.teamwork_resolve_gate(
                            &rid_rej,
                            &gid_rej,
                            GateStatus::Rejected,
                            Some("rejected".to_owned()),
                            window,
                            cx,
                        );
                    });
                }),
        );
    }

    let sh_review = shell;
    let rid_review = run_id;
    let ws_review = workspace_id;
    actions = actions.child(
        Button::new(
            format!("session-tw-gate-{gate_id}-review"),
            "Review in Work panel",
        )
        .size(ButtonSize::Compact)
        .variant(ButtonVariant::Ghost)
        .on_click(move |_, cx| {
            let _ = sh_review.update(cx, |s, cx| {
                s.open_teamwork_work_panel(&ws_review, &rid_review, cx);
            });
        }),
    );

    let selector_gid = gate_id.clone();
    let card = div()
        .id(SharedString::from(format!(
            "session-tw-gate-card-{gate_id}"
        )))
        .debug_selector(move || format!("session-teamwork-gate-{selector_gid}"))
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.status.warning_border)
        .bg(p.status.warning_bg)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .min_w_0()
                .child(Badge::tag(badge_label).tone(BadgeTone::Warning))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(p.text.primary)
                        .child(gate.title),
                ),
        )
        .when(!gate.body_preview.is_empty(), |card| {
            card.child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(gate.body_preview),
            )
        })
        .child(actions);

    div()
        .flex_none()
        .px(px(SPACE_4))
        .pb(px(SPACE_2))
        .child(
            div()
                .w_full()
                .max_w(px(LAYOUT_CONVERSATION_READING))
                .mx_auto()
                .child(card),
        )
        .into_any_element()
}

fn session_work_strip(
    kind: WorkTabKind,
    title: String,
    status: Badge,
    pending_gates: usize,
    leading_status: Option<GlyphState>,
    cx: &App,
    open: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let p = cx.theme().palette;
    let label = kind.label();
    let key = label.to_ascii_lowercase();
    let title = if title.trim().is_empty() {
        label.to_owned()
    } else {
        format!("{label} · {title}")
    };
    let leading = match leading_status {
        Some(glyph) => {
            let status_selector = match glyph {
                GlyphState::Running => format!("session-{key}-status-running"),
                GlyphState::Waiting => format!("session-{key}-status-waiting"),
                GlyphState::Done => format!("session-{key}-status-done"),
                GlyphState::Error => format!("session-{key}-status-error"),
                GlyphState::Idle | GlyphState::Unreachable => format!("session-{key}-status-idle"),
            };
            div()
                .debug_selector(move || status_selector.clone())
                .flex_none()
                .child(AgentStatus::new(glyph).size(AgentStatusSize::Small))
                .into_any_element()
        }
        None => Icon::new(kind.icon())
            .size(IconSize::Small)
            .color(p.accent.fg)
            .into_any_element(),
    };
    let strip = div()
        .id(SharedString::from(format!("session-open-{key}")))
        .debug_selector(move || format!("session-{key}-link"))
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_3))
        .py(px(6.0))
        .rounded(px(RADIUS_2XL))
        .border_1()
        .border_color(p.border.subtle)
        .bg(p.surface.sunken)
        .cursor_pointer()
        .hover(move |s| s.bg(p.fill.hover_raised))
        .on_click(move |_, _, cx| open(cx))
        .child(leading)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.primary)
                .child(title),
        )
        .child(status)
        .when(pending_gates > 0, |strip| {
            let gates = if pending_gates == 1 { "gate" } else { "gates" };
            strip.child(
                Badge::tag(format!("{pending_gates} pending {gates}")).tone(BadgeTone::Warning),
            )
        })
        .child(
            Icon::new(IconName::ChevronRight)
                .size(IconSize::Small)
                .color(p.text.tertiary),
        );
    div()
        .flex_none()
        .px(px(SPACE_4))
        .pb(px(SPACE_2))
        .child(
            div()
                .w_full()
                .max_w(px(LAYOUT_CONVERSATION_READING))
                .mx_auto()
                .child(strip),
        )
        .into_any_element()
}

impl RenderOnce for SessionPageView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let frame = self.frame;
        let theme = *cx.theme();
        let p = theme.palette;
        let wait_shell = frame.shell.clone();
        let chat_context_id = ElementId::Name(SharedString::from(format!(
            "session-chat-context:{}",
            frame.session
        )));
        let chat_context_entity =
            window.use_keyed_state(chat_context_id, cx, |_, _| SessionChatContext::default());
        *frame.chat_context.borrow_mut() = Some(chat_context_entity.downgrade());
        let chat_context = chat_context_entity.read(cx).clone();
        let ended_bar = frame.ended.map(|ended| {
            let (resume_shell, resume_session) = (frame.shell.clone(), frame.session.clone());
            let (start_shell, start_session) = (frame.shell.clone(), frame.session.clone());
            div()
                .debug_selector(|| "session-ended".to_owned())
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .px(px(SPACE_4))
                .pb(px(SPACE_2))
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(ended.reason)
                .child(div().flex_1())
                .when(ended.resume, |bar| {
                    bar.child(
                        Button::new("session-resume", "Resume")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .disabled(ended.busy)
                            .on_click(move |_, cx| {
                                let _ = resume_shell.update(cx, |shell, cx| {
                                    shell.resume_session(&resume_session, cx)
                                });
                            }),
                    )
                })
                .when(ended.start_new, |bar| {
                    bar.child(
                        Button::new("session-start-new", START_NEW)
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .disabled(ended.busy)
                            .on_click(move |_, cx| {
                                let _ = start_shell.update(cx, |shell, cx| {
                                    shell.start_new_session(&start_session, cx)
                                });
                            }),
                    )
                })
        });
        let delegate = frame.can_delegate.then(|| {
            let (shell, session) = (frame.shell.clone(), frame.session.clone());
            Button::new("session-delegate", "Delegate")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .on_click(move |window, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.open_delegate(&session, window, cx));
                })
        });
        let assistant_name = frame.kind.clone();
        let context_shell = frame.shell.clone();
        let header = frame.terminal_arm.then(|| {
            let show_kind = frame.title != frame.kind;
            div()
                .debug_selector(|| "session-header".to_owned())
                .flex()
                .flex_none()
                .flex_row()
                .items_center()
                .gap(px(SPACE_2))
                .h(px(SESSION_HEADER_HEIGHT))
                .px(px(SPACE_4))
                .child(AgentStatus::new(frame.status).size(AgentStatusSize::XSmall))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_TITLE_SM)
                        .text_color(p.text.primary)
                        .child(frame.title),
                )
                .when(show_kind, |header| {
                    header.child(
                        div()
                            .debug_selector(|| "session-kind".to_owned())
                            .flex_none()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.tertiary)
                            .child(frame.kind),
                    )
                })
                .child(
                    div()
                        .debug_selector(|| "session-arm".to_owned())
                        .flex_none()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.tertiary)
                        .child("Terminal"),
                )
                .child(div().flex_1())
                .when_some(frame.mode_chip, |header, chip| {
                    header.child(div().flex_none().child(chip))
                })
                .when_some(frame.mode_note, |header, note| {
                    header.child(
                        div()
                            .debug_selector(|| "session-mode-note".to_owned())
                            .flex_none()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.tertiary)
                            .child(note),
                    )
                })
                .when_some(delegate, |header, button| header.child(button))
                .when_some(frame.stop_aside, |header, held| {
                    let shell = frame.shell.clone();
                    let session = frame.session.clone();
                    header.child(
                        Button::new("session-stop", "Stop")
                            .size(ButtonSize::Compact)
                            .variant(ButtonVariant::Secondary)
                            .disabled(held)
                            .on_click(move |_, cx| {
                                let _ =
                                    shell.update(cx, |shell, cx| shell.stop_session(&session, cx));
                            }),
                    )
                })
        });
        let body = match (
            frame.transcript,
            frame.failure,
            frame.terminal,
            frame.surface,
        ) {
            (Some(rows), _, _, _) => transcript_body(TranscriptBodyProps {
                rows,
                shell: &frame.shell,
                session: &frame.session,
                assistant_name: &assistant_name,
                agent_descriptions: frame.agent_descriptions,
                host_unreachable: frame.host_unreachable,
                host_label: &frame.host_label,
                jump_to: chat_context.jump_request.clone(),
            }),
            (_, Some(detail), Some(terminal), _) => {
                let (shell, workspace) = (frame.shell, frame.workspace);
                attach_failed_banner(SESSION_ATTACH_FAILED, detail, move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.retry_attach(&workspace, &terminal, cx);
                    });
                })
            }
            (_, _, _, Some(surface)) => div()
                .debug_selector(|| "session-terminal".to_owned())
                .flex_1()
                .min_h_0()
                .child(surface)
                .into_any_element(),
            (_, _, None, _) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.tertiary)
                .child("This session has no terminal to show.")
                .into_any_element(),
            _ => div().flex_1().into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .when_some(header, |page, header| page.child(header))
            .child(body)
            .when_some(frame.notice, |page, notice| {
                page.child(
                    div()
                        .debug_selector(|| "session-notice".to_owned())
                        .flex_none()
                        .px(px(SPACE_4))
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.status.danger_fg)
                        .child(notice),
                )
            })
            .when_some(ended_bar, |page, bar| page.child(bar))
            .when_some(frame.queue, |page, dock| {
                page.child(
                    div()
                        .debug_selector(|| "session-queue".to_owned())
                        .flex_none()
                        .px(px(SPACE_4))
                        .pb(px(SPACE_2))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(LAYOUT_CONVERSATION_READING))
                                .mx_auto()
                                .child(dock),
                        ),
                )
            })
            .when_some(frame.child_wait, |page, wait| {
                page.child(child_wait_strip(&wait, wait_shell, &theme))
            })
            .when_some(frame.swarm_link, |page, link| {
                let open_shell = context_shell.clone();
                page.child(session_work_strip(
                    WorkTabKind::Swarm,
                    link.title,
                    Badge::tag(link.status_label).tone(link.status_tone),
                    0,
                    None,
                    cx,
                    move |cx| {
                        let _ = open_shell.update(cx, |shell, cx| {
                            shell.open_workspace_swarm_panel(
                                &link.workspace_id,
                                &link.mission_id,
                                cx,
                            );
                        });
                    },
                ))
            })
            .when_some(frame.teamwork_link, |page, link| {
                let open_shell = context_shell.clone();
                page.child(session_work_strip(
                    WorkTabKind::Teamwork,
                    link.title,
                    Badge::tag(link.status_label).tone(link.status_tone),
                    link.pending_gates,
                    Some(link.status),
                    cx,
                    move |cx| {
                        let _ = open_shell.update(cx, |shell, cx| {
                            shell.open_teamwork_work_panel(&link.workspace_id, &link.run_id, cx);
                        });
                    },
                ))
            })
            .children(
                frame
                    .teamwork_pending_gates
                    .into_iter()
                    .map(|gate| session_teamwork_gate_callout(gate, context_shell.clone(), cx)),
            )
            .when(!frame.terminal_arm, |page| {
                let task_list_banner = frame.task_list.map(|list| {
                    let task_list_id = format!("session-composer-task-list-{}", frame.session);
                    div().flex_none().px(px(SPACE_4)).pb(px(SPACE_2)).child(
                        div()
                            .w_full()
                            .max_w(px(LAYOUT_CONVERSATION_READING))
                            .mx_auto()
                            .child(
                                TaskList::new(task_list_id, Rc::new(list))
                                    .working(frame.working)
                                    .presentation(TaskListPresentation::Composer),
                            ),
                    )
                });
                let reply_banner = chat_context.reply.map(|reply| {
                    let entity = chat_context_entity.clone();
                    let cancel_shell = context_shell.clone();
                    let jump_entity = chat_context_entity.clone();
                    let jump_shell = context_shell.clone();
                    let target_id: SharedString = reply.message_id.into();
                    quote_banner_view(
                        QuoteBannerProps {
                            banner_selector: "session-replying",
                            bar_selector: Some("session-reply-bar"),
                            jump_id: "session-reply-preview-jump",
                            jump_selector: Some("session-reply-preview-jump"),
                            author_selector: Some("session-reply-author"),
                            preview_selector: Some("session-reply-preview-text"),
                            cancel_id: "session-reply-cancel",
                            cancel_tooltip: "Cancel reply",
                            author: reply.author.into(),
                            preview: reply.preview.into(),
                            badge: None,
                            bar_color: p.accent.default,
                            author_color: p.accent.fg,
                            on_jump: Some(Rc::new(move |_, cx| {
                                jump_entity.update(cx, |ctx_state, cx| {
                                    ctx_state.jump_gen = ctx_state.jump_gen.wrapping_add(1);
                                    ctx_state.jump_request =
                                        Some((ctx_state.jump_gen, target_id.clone()));
                                    cx.notify();
                                });
                                let _ = jump_shell.update(cx, |_, cx| cx.notify());
                            })),
                            on_cancel: Rc::new(move |_, cx| {
                                entity.update(cx, |ctx_state, cx| {
                                    ctx_state.reply = None;
                                    cx.notify();
                                });
                                let _ = cancel_shell.update(cx, |_, cx| cx.notify());
                            }),
                        },
                        p,
                    )
                });
                page.when_some(task_list_banner, |page, banner| page.child(banner))
                    .when_some(reply_banner, |page, banner| {
                        page.child(
                            div().flex_none().px(px(SPACE_4)).pb(px(SPACE_2)).child(
                                div()
                                    .w_full()
                                    .max_w(px(LAYOUT_CONVERSATION_READING))
                                    .mx_auto()
                                    .child(banner),
                            ),
                        )
                    })
                    .child(div().flex_none().pb(px(SPACE_3)).child(frame.composer))
            })
    }
}

impl Shell {
    /// The open session when it is a chat: its transcript is what the bridge follows while the view shows it.
    pub(super) fn open_chat_session(&self, cx: &App) -> Option<String> {
        if !matches!(self.model.canvas(), Canvas::Session(_)) {
            return None;
        }
        let id = self.model.snapshot().active_session.clone()?;
        let state = self.store.read(cx).state();
        let session = state.agents.iter().find(|session| session.id == id)?;
        (!is_terminal_arm(session)).then_some(id)
    }

    /// Follows the transcript of the chat session the view shows, and stops following the one it no longer shows.
    pub(super) fn sync_chat_watch(&mut self, cx: &mut Context<Self>) {
        self.sync_side_questions(cx);
        let wanted = self.open_chat_session(cx);
        if wanted == self.chat_watched {
            return;
        }
        if let Some(service) = &self.service {
            if let Some(old) = &self.chat_watched {
                service.unwatch_chat(old);
            }
            if let Some(new) = &wanted {
                service.watch_chat(new);
            }
        }
        self.chat_history_pending.clear();
        self.chat_watched = wanted;
    }

    /// Asks for the page of items before the oldest one the transcript holds, when the service has older ones. The store
    /// adds the page when the bridge relays it; a refusal other than a stale cursor is kept above the composer.
    pub(super) fn load_older_chat(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if self.chat_history_pending.contains(session) {
            return;
        }
        let before = {
            let state = self.store.read(cx).state();
            state
                .chat
                .get(session)
                .filter(|transcript| transcript.has_older())
                .and_then(|transcript| transcript.history_cursor())
        };
        let Some(before) = before else {
            return;
        };
        self.chat_history_pending.insert(session.to_owned());
        let params = ChatHistoryParams {
            session: session.to_owned(),
            before: Some(before),
            limit: Some(160),
        };
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_chat_history(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.chat_history_pending.remove(&id);
                // A stale cursor means the stream resets and its snapshot brings the transcript back.
                if let Err(refusal) = answer
                    && refusal.code() != Some(chat::CURSOR_STALE)
                {
                    shell.session_notices.insert(
                        id,
                        format!("Could not load older messages: {}", refusal.sentence()),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The open session's view. Its terminal is attached the first time the view is drawn, the way the Work panel
    /// attaches a terminal it selects. Its composer follows the session's state and the call it has in flight.
    pub(super) fn session_frame(&mut self, cx: &mut Context<Self>) -> Option<SessionFrame> {
        if !matches!(self.model.canvas(), Canvas::Session(_)) {
            return None;
        }
        let id = self.model.snapshot().active_session.clone()?;
        let (
            session,
            kinds,
            queue,
            waiting,
            swarm_snapshot,
            teamwork_snapshot,
            swarm_link,
            teamwork_link,
            teamwork_pending_gates,
            workspace_path,
        ) = {
            let state = self.store.read(cx).state();
            let session = state
                .agents
                .iter()
                .find(|session| session.id == id)?
                .clone();
            let queue = state
                .agent_queues
                .as_ref()
                .and_then(|queues| queues.get(&id).cloned());
            let waiting = child_wait(&state.agents, &session);
            let swarm_snapshot = state.workspace_swarms.get(&id).cloned();
            let teamwork_snapshot = state.newest_teamwork_for_session(&id).cloned();
            let workspace_path = state
                .workspace(&session.workspace_id)
                .map(|ws| ws.path.clone());
            let teamwork_link = teamwork_snapshot.as_ref().map(|snapshot| {
                let run = &snapshot.run;
                let (status, status_label, status_tone) = teamwork_strip_status(snapshot);
                SessionTeamworkLink {
                    workspace_id: session.workspace_id.clone(),
                    run_id: run.id.clone(),
                    title: run.title.clone(),
                    status,
                    status_label,
                    status_tone,
                    pending_gates: snapshot.pending_gates_count(),
                }
            });
            let teamwork_pending_gates = teamwork_snapshot
                .as_ref()
                .map(|snapshot| {
                    let busy = self.work_panel_teamwork.is_busy(&snapshot.run.id);
                    snapshot
                        .pending_gates()
                        .into_iter()
                        .map(|gate| SessionTeamworkGate {
                            workspace_id: session.workspace_id.clone(),
                            run_id: snapshot.run.id.clone(),
                            gate_id: gate.id.clone(),
                            gate_type: gate.gate_type,
                            title: gate.title.clone(),
                            body_preview: clamp_preview(&gate.body, 2, 180),
                            options: gate.options.clone(),
                            busy,
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let swarm_link = swarm_snapshot.as_ref().map(|snap| {
                let (status_label, status_tone) = match snap.mission.status {
                    WorkspaceSwarmMissionStatus::Active => ("Active", BadgeTone::Accent),
                    WorkspaceSwarmMissionStatus::Completed => ("Completed", BadgeTone::Success),
                    WorkspaceSwarmMissionStatus::Closed | WorkspaceSwarmMissionStatus::Unknown => {
                        ("Closed", BadgeTone::Neutral)
                    }
                };
                SessionSwarmLink {
                    workspace_id: snap.mission.workspace_id.clone(),
                    mission_id: snap.mission.id.clone(),
                    title: snap.mission.title.clone(),
                    status_label,
                    status_tone,
                }
            });
            (
                session,
                state.agent_kinds.clone(),
                queue,
                waiting,
                swarm_snapshot,
                teamwork_snapshot,
                swarm_link,
                teamwork_link,
                teamwork_pending_gates,
                workspace_path,
            )
        };
        // A chat session draws its transcript from its first frame, empty until the stream's snapshot arrives; a
        // terminal session draws one only where a test holds a transcript for it. The secret requests the agent asked
        // for sit in the transcript by their time (X-CH-07).
        let agent = kinds
            .iter()
            .find(|kind| kind.id == session.kind)
            .map_or("The agent", |kind| kind.name.as_str());
        let secrets = self.session_secret_cards(&id, agent, cx);
        let call = self.session_calls.get(&id).copied();
        let question_sending = self.question_sending.iter().any(|(sess, _)| sess == &id);
        let (chat_revision, resolved_status) = {
            let state = self.store.read(cx).state();
            let source_transcript = self
                .chat_transcripts
                .get(&id)
                .or_else(|| state.chat.get(&id));
            let revision = source_transcript.map(ChatTranscript::revision);
            let status = session_state_with_context(
                &session,
                SessionStateContext {
                    teamwork: teamwork_snapshot.as_ref(),
                    chat_items: source_transcript.map(ChatTranscript::items),
                    swarm: swarm_snapshot.as_ref(),
                    question_sending,
                },
            );
            (revision, status)
        };
        let session_working =
            resolved_status == AgentState::Running || call == Some(SessionCall::Sending);
        let cache_key = TranscriptCacheKey {
            chat_revision,
            session_working,
            secrets_fingerprint: secrets_fingerprint(&secrets),
            question_state_fingerprint: question_state_fingerprint(
                &id,
                &self.question_sending,
                &self.question_answered,
            ),
            swarm_revision: swarm_revision(swarm_snapshot.as_ref()),
            teamwork_revision: teamwork_revision(teamwork_snapshot.as_ref()),
            workspace_path: workspace_path.clone(),
        };
        let composer = self.session_composer(&id, cx);
        let cached = self
            .session_composers
            .get(&id)
            .and_then(|entry| entry.transcript_cache.as_ref())
            .filter(|cached| cached.key == cache_key)
            .map(|cached| (cached.rows.clone(), cached.task_list.clone()));
        let (transcript, task_list) = match cached {
            Some(pair) => pair,
            None => {
                let (rows, task_list) = {
                    let state = self.store.read(cx).state();
                    let tracking = QuestionTracking {
                        session_id: &id,
                        sending: &self.question_sending,
                        answered: &self.question_answered,
                    };
                    let source_transcript = self
                        .chat_transcripts
                        .get(&id)
                        .or_else(|| state.chat.get(&id));
                    let chat_items = source_transcript.map(ChatTranscript::items).unwrap_or(&[]);
                    let task_list = resolve_session_checklist(swarm_snapshot.as_ref(), chat_items)
                        .filter(|list| !list.tasks.is_empty());
                    let rows = match source_transcript {
                        Some(transcript) => Some(Rc::new(transcript_rows_for_session(
                            transcript,
                            &secrets,
                            session_working,
                            tracking,
                            workspace_path.as_deref(),
                        ))),
                        None if !is_terminal_arm(&session) => {
                            Some(Rc::new(transcript_rows_for_session(
                                &ChatTranscript::default(),
                                &secrets,
                                session_working,
                                tracking,
                                workspace_path.as_deref(),
                            )))
                        }
                        None => None,
                    };
                    (rows, task_list)
                };
                if let Some(entry) = self.session_composers.get_mut(&id) {
                    #[cfg(test)]
                    let builds = entry
                        .transcript_cache
                        .as_ref()
                        .map_or(0, |prev| prev.builds)
                        + 1;
                    entry.transcript_cache = Some(CachedTranscriptFrame {
                        key: cache_key,
                        rows: rows.clone(),
                        task_list: task_list.clone(),
                        #[cfg(test)]
                        builds,
                    });
                }
                (rows, task_list)
            }
        };
        if let Some(terminal) = session.terminal_id.as_deref()
            && !self.terminal_views.contains_key(terminal)
            && transcript.is_none()
        {
            self.attach_view(&session.workspace_id, terminal, cx);
        }
        let (surface, failure) = match session
            .terminal_id
            .as_deref()
            .and_then(|terminal| self.terminal_views.get(terminal))
        {
            Some(view) => (Some(view.surface.clone()), view.failure.clone()),
            None => (None, None),
        };
        // An ended run's terminal may already be gone: its refused attach is not an error to retry.
        let failure = failure.filter(|_| session.execution.state != TerminalState::Exited);
        let kind_resumable = kinds
            .iter()
            .any(|kind| kind.id == session.kind && kind.resumable);
        let resumable = can_resume(&session, kind_resumable);
        let terms = composer_terms(&session, resumable, call);
        let modes = kinds
            .iter()
            .find(|kind| kind.id == session.kind)
            .and_then(|kind| session_modes(kind, &session));
        let chat_context = self
            .session_composers
            .get(&id)
            .map(|entry| entry.chat_context.clone())
            .unwrap_or_default();
        composer.update(cx, |composer, cx| {
            composer.set_busy(terms.busy, cx);
            composer.set_live_input(terms.live, cx);
            composer.set_disabled_reason(terms.reason.map(SharedString::from), cx);
            composer.set_resume_offered(terms.resume, cx);
            // The chip always shows the service's mode; a pick only asks for a change.
            match &modes {
                Some(modes) => {
                    composer.set_access_modes(
                        super::start_page::access_modes(&modes.choices),
                        modes.selected,
                        cx,
                    );
                    composer.set_access_note(modes.note.clone().map(SharedString::from), cx);
                }
                None => {
                    composer.set_access_modes(Vec::new(), 0, cx);
                    composer.set_access_note(None, cx);
                }
            }
        });
        self.sync_session_options(&id, &composer, cx);
        let terminal_arm = is_terminal_arm(&session) && transcript.is_none();
        let (mode_chip, mode_note) = match (&modes, terminal_arm) {
            (Some(modes), true) => (
                Some(self.session_mode_chip(&id, modes, cx)),
                modes.note.clone(),
            ),
            _ => (None, None),
        };
        // A terminal-arm run has no composer, so only terminal-arm sessions show header Stop and Delegate.
        let stop_aside = terminal_arm && is_live(&session);
        let queue = queue.and_then(|prompts| {
            let dock = self.session_composers.get(&id)?.dock.clone();
            let runs = session.execution.state != TerminalState::Exited;
            let path = send_now_path(&session);
            dock.update(cx, |dock, cx| {
                dock.set_items(queued_items(&prompts), cx);
                dock.set_send_now_enabled(runs, cx);
                dock.set_send_now_path(path, cx);
            });
            Some(dock)
        });
        let ended = (terminal_arm && session.execution.state == TerminalState::Exited).then(|| {
            // The vendor CLI prints "No conversation found" and exits when the saved conversation is missing.
            let shown_gone = surface.as_ref().is_some_and(|surface| {
                let feed = surface.read(cx).feed();
                screen_says_conversation_gone((0..feed.lines()).map(|row| feed.row_text(row)))
            });
            let gone = self.session_resume_gone.contains(&id) || shown_gone;
            let offer = ended_offer(&session, resumable, gone);
            let reason = match call {
                Some(SessionCall::Resuming) => RESUMING.to_owned(),
                Some(SessionCall::Starting) => STARTING.to_owned(),
                _ => offer.reason,
            };
            EndedFrame {
                reason,
                resume: offer.resume,
                start_new: offer.start_new,
                busy: call.is_some() || self.service.is_none(),
            }
        });
        let wait_strip = waiting.map(|wait| ChildWaitStrip {
            agent: kind_name(&wait.kind, &kinds),
            elapsed: elapsed_words(wait.started_at_ms, now_ms()),
            child: wait.child,
        });
        Some(SessionFrame {
            child_wait: wait_strip,
            stop_aside: stop_aside.then_some(call.is_some()),
            terminal_arm,
            ended,
            mode_chip,
            mode_note,
            title: session_title(&session, &kinds),
            kind: kind_name(&session.kind, &kinds),
            status: {
                if call == Some(SessionCall::Sending) {
                    GlyphState::Running
                } else {
                    glyph_state(resolved_status)
                }
            },
            workspace: session.workspace_id.clone(),
            terminal: session.terminal_id.clone(),
            surface,
            failure,
            notice: self.session_notices.get(&id).cloned(),
            composer,
            queue,
            shell: cx.entity().downgrade(),
            session: id.clone(),
            can_delegate: terminal_arm
                && self.service.is_some()
                && session.execution.state != TerminalState::Exited,
            host_unreachable: self.service.is_none(),
            host_label: host_label_of_session(self.store.read(cx).state(), &id),
            transcript,
            swarm_link,
            teamwork_link,
            teamwork_pending_gates,
            task_list,
            working: session_working,
            agent_descriptions: kinds
                .iter()
                .filter_map(|kind| {
                    kind.description
                        .as_ref()
                        .map(|desc| (kind.id.clone(), desc.clone()))
                })
                .collect(),
            chat_context,
        })
    }

    /// The view of the open remote session, while the Canvas shows a session This PC does not run (STAT-16). Its
    /// terminal is attached the first time the view is drawn, as a local session's is, and dropped with the view.
    pub(super) fn remote_session_frame(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<RemoteSessionFrame> {
        let open = self
            .model
            .open_remote_session()
            .filter(|_| matches!(self.model.canvas(), Canvas::Session(_)))
            .map(|(host, id)| (host.to_owned(), id.to_owned()));
        let view = open.and_then(|(host, id)| {
            crate::model::remote_sessions::remote_session_view(
                self.store.read(cx).state(),
                &host,
                &id,
            )
        });
        let Some(view) = view else {
            self.remote_terminal = None;
            return None;
        };
        let terminal = view.terminal.clone();
        if let Some(terminal) = terminal.as_deref()
            && !self
                .remote_terminal
                .as_ref()
                .is_some_and(|attached| attached.is(&view.host, terminal))
        {
            self.attach_remote_terminal(&view.host, terminal, cx);
        }
        let shown = terminal.as_deref().and_then(|terminal| {
            self.remote_terminal
                .as_ref()
                .filter(|attached| attached.is(&view.host, terminal))
        });
        Some(RemoteSessionFrame {
            surface: shown.map(|attached| attached.surface.clone()),
            out_of_contact: shown.is_some_and(|attached| attached.out_of_contact),
            failure: shown.and_then(|attached| attached.failure.clone()),
            shell: cx.entity().downgrade(),
            view,
        })
    }

    /// The header's mode chip of `session` for its kind's modes, kept while the kind lists the same names. It shows the
    /// mode the service reports, and a pick calls `set_session_mode`, as the composer's chip does.
    fn session_mode_chip(
        &mut self,
        session: &str,
        modes: &SessionModes,
        cx: &mut Context<Self>,
    ) -> Entity<SelectView> {
        let names: Vec<String> = modes
            .choices
            .iter()
            .map(|choice| choice.name.clone())
            .collect();
        let kept = self
            .session_mode_chips
            .get(session)
            .filter(|chip| chip.names == names)
            .map(|chip| chip.entity.clone());
        let entity = match kept {
            Some(entity) => entity,
            None => {
                let id = session.to_owned();
                let select = cx.new(|cx| {
                    SelectView::new(names.clone(), cx)
                        .label("Mode")
                        .selected(Some(modes.selected))
                });
                let events =
                    cx.subscribe(
                        &select,
                        move |shell, _, event: &SelectEvent, cx| match event {
                            SelectEvent::Changed(index) => shell.set_session_mode(&id, *index, cx),
                        },
                    );
                self.session_mode_chips.insert(
                    session.to_owned(),
                    SessionModeChip {
                        entity: select.clone(),
                        names,
                        _events: events,
                    },
                );
                select
            }
        };
        entity.update(cx, |select, cx| {
            select.set_selected(Some(modes.selected), cx)
        });
        entity
    }

    /// The composer of a session, created on first use and then kept, so its draft survives redraws and switches. It
    /// queues while the agent is busy only when the service keeps a queue; when that changes it is built again,
    /// keeping its draft.
    pub(super) fn session_composer(
        &mut self,
        session: &str,
        cx: &mut Context<Self>,
    ) -> Entity<Composer> {
        let queueing = self.store.read(cx).state().agent_queues.is_some();
        let (draft, annotations, prev_chat_context, prev_attachments, prev_transcript_cache) =
            match self.session_composers.get(session) {
                Some(kept) if kept.queueing == queueing => return kept.entity.clone(),
                Some(kept) => (
                    Some(kept.entity.read(cx).draft(cx)),
                    kept.entity.read(cx).element_annotations().to_vec(),
                    kept.chat_context.borrow().clone(),
                    kept.attachments.clone(),
                    kept.transcript_cache.clone(),
                ),
                None => (
                    None,
                    Vec::new(),
                    None,
                    Rc::new(RefCell::new(
                        super::composer_attachments::PendingComposerAttachments::default(),
                    )),
                    None,
                ),
            };
        let mut built = self.build_session_composer(session, queueing, prev_attachments, cx);
        built.transcript_cache = prev_transcript_cache;
        if let Some(prev) = prev_chat_context {
            *built.chat_context.borrow_mut() = Some(prev);
        }
        if let Some(draft) = draft {
            built
                .entity
                .update(cx, |composer, cx| composer.set_draft(&draft, cx));
        }
        if !annotations.is_empty() {
            built.entity.update(cx, |composer, cx| {
                composer.set_element_annotations(annotations, cx);
            });
        }
        if !built.attachments.borrow().is_empty() {
            built
                .attachments
                .borrow()
                .sync_to_composer(&built.entity, cx);
        }
        let entity = built.entity.clone();
        self.session_composers.insert(session.to_owned(), built);
        entity
    }

    fn build_session_composer(
        &mut self,
        session: &str,
        queueing: bool,
        attachments: Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>,
        cx: &mut Context<Self>,
    ) -> SessionComposer {
        let id = session.to_owned();
        let picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let entity = cx.new(|cx| {
            Composer::new(picker, Vec::new(), cx)
                .voice_unavailable(VOICE_LATER)
                .attach(true)
                .model_picker(false)
                .queueing(queueing)
        });
        let event_attachments = attachments.clone();
        let events = cx.subscribe(
            &entity,
            move |shell, composer, event: &ComposerEvent, cx| match event {
                ComposerEvent::Send(text) => {
                    shell.send_prompt(&id, text.clone(), composer.clone(), cx);
                }
                ComposerEvent::Queue(text) => {
                    shell.queue_prompt(&id, text.clone(), composer.clone(), cx);
                }
                ComposerEvent::RetrySend => {
                    let text = composer.read(cx).composed_draft(cx);
                    shell.send_prompt(&id, text, composer.clone(), cx);
                }
                ComposerEvent::Stop => shell.stop_session(&id, cx),
                ComposerEvent::RefreshModels(agent) => shell.refresh_agent_models(*agent, cx),
                ComposerEvent::ListingOpened(agent) => shell.open_agent_listing(*agent, cx),
                ComposerEvent::Resume => shell.resume_session(&id, cx),
                ComposerEvent::AccessChanged(index) => shell.set_session_mode(&id, *index, cx),
                ComposerEvent::ModelChanged(choice) => shell.set_session_options(&id, choice, cx),
                ComposerEvent::AttachFiles => {
                    shell.attach_bucket_files(event_attachments.clone(), composer.clone(), cx);
                }
                ComposerEvent::PasteFromClipboard => {
                    Shell::attach_bucket_clipboard(&event_attachments, &composer, cx);
                }
                ComposerEvent::DroppedFiles(paths) => {
                    Shell::attach_bucket_paths(&event_attachments, paths, &composer, cx);
                }
                ComposerEvent::RemoveAttachment(attachment_id) => {
                    Shell::remove_bucket_attachment(
                        &event_attachments,
                        *attachment_id,
                        &composer,
                        cx,
                    );
                }
                ComposerEvent::MentionQuery(query) => {
                    let target =
                        super::composer_mentions::ComposerMentionTarget::Session(id.clone());
                    shell.handle_composer_mention_query(
                        &target,
                        composer.clone(),
                        query.clone(),
                        cx,
                    );
                }
                _ => {}
            },
        );
        // Edit brings a queued message back to this composer rather than editing it inline above it.
        let dock = cx.new(|_| QueuedMessages::new().edit_in_composer(true));
        let id = session.to_owned();
        let dock_events = cx.subscribe(&dock, move |shell, _, event: &QueuedMessagesEvent, cx| {
            shell.on_queue_event(&id, event, cx);
        });
        SessionComposer {
            entity,
            dock,
            queueing,
            chat_context: Rc::new(RefCell::new(None)),
            attachments,
            transcript_cache: None,
            _events: events,
            _dock_events: dock_events,
        }
    }

    fn set_session_quote(
        &mut self,
        session: &str,
        quote: PendingSessionQuote,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = quote.preview.trim();
        if trimmed.is_empty() {
            return;
        }
        let preview = clamp_preview(
            trimmed,
            SESSION_REPLY_PREVIEW_MAX_LINES,
            SESSION_REPLY_PREVIEW_MAX_CHARS,
        );
        let composer = self.session_composer(session, cx);
        if let Some(slot) = self
            .session_composers
            .get(session)
            .and_then(|entry| entry.chat_context.borrow().clone())
            .and_then(|weak| weak.upgrade())
        {
            slot.update(cx, |ctx_state, cx| {
                ctx_state.reply = Some(PendingSessionQuote { preview, ..quote });
                cx.notify();
            });
        }
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    fn pending_reply_ref(&self, session: &str, cx: &App) -> Option<ChatReplyRef> {
        // A side-question session keeps its quote on its tab.
        if let Some(reply) = self.side_questions.reply_of_session(session) {
            return Some(ChatReplyRef {
                item_id: reply.message_id.clone(),
                speaker: reply.author.clone(),
                preview: reply.preview.clone(),
                is_excerpt: reply.is_excerpt,
            });
        }
        let slot = self
            .session_composers
            .get(session)
            .and_then(|entry| entry.chat_context.borrow().clone())
            .and_then(|weak| weak.upgrade())?;
        let state = slot.read(cx);
        let reply = state.reply.as_ref()?;
        Some(ChatReplyRef {
            item_id: reply.message_id.clone(),
            speaker: reply.author.clone(),
            preview: reply.preview.clone(),
            is_excerpt: reply.is_excerpt,
        })
    }

    fn clear_session_chat_context(&mut self, session: &str, cx: &mut Context<Self>) {
        self.side_questions.clear_reply_of_session(session);
        if let Some(slot) = self
            .session_composers
            .get(session)
            .and_then(|entry| entry.chat_context.borrow().clone())
            .and_then(|weak| weak.upgrade())
        {
            slot.update(cx, |ctx_state, cx| {
                ctx_state.reply = None;
                cx.notify();
            });
        }
    }

    /// Prepares clean visible user text, full `wire_prompt` metadata, and structured protocol
    /// annotations when browser element annotations are attached.
    fn prepare_prompt_payload(
        &self,
        text: String,
        composer: &Entity<Composer>,
        cx: &App,
    ) -> (String, Option<String>, Vec<ChatAnnotationComment>) {
        let view = composer.read(cx);
        let annotations = view.element_annotations();
        if annotations.is_empty() {
            return (text, None, Vec::new());
        }
        let display_text = view.draft(cx).trim().to_owned();
        let wire_prompt = if text.starts_with("[Browser Element Annotations]") {
            text
        } else {
            compose_prompt_with_annotations(&text, annotations)
        };
        let structured = annotations.iter().map(element_annotation_to_wire).collect();
        (display_text, Some(wire_prompt), structured)
    }

    /// The pending attachments of `session`: those of its own composer, else of the side-question tab it runs in.
    fn session_attachment_bucket(
        &self,
        session: &str,
    ) -> Option<Rc<RefCell<super::composer_attachments::PendingComposerAttachments>>> {
        // A side-question session is typed into from its tab, never from a session composer.
        self.side_questions
            .attachments_of_session(session)
            .or_else(|| {
                self.session_composers
                    .get(session)
                    .map(|entry| entry.attachments.clone())
            })
    }

    fn stage_session_attachments(
        &self,
        session: &str,
        cx: &App,
    ) -> Result<Vec<PromptAttachment>, String> {
        let pending = self
            .session_attachment_bucket(session)
            .map(|bucket| bucket.borrow().items().to_vec())
            .unwrap_or_default();
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.session_workspace_root(session, cx);
        let paths = super::composer_attachments::stage_attachments_into_or_fallback(
            &pending,
            root.as_deref(),
        )?;
        Ok(paths
            .into_iter()
            .map(|path| PromptAttachment { path })
            .collect())
    }

    /// Whether a message sent to `session` now goes to its working agent at once (decision 0263), from the store's
    /// latest view of it.
    fn session_sends_live(&self, session: &str, cx: &App) -> bool {
        self.store
            .read(cx)
            .state()
            .agents
            .iter()
            .find(|agent| agent.id == session)
            .is_some_and(sends_live)
    }

    /// Types the draft into the session. The draft stays, read-only, until the service accepts the prompt. While the
    /// agent works and takes messages live (decision 0263), the prompt is forced in so it reaches the agent at once
    /// without stopping it; if the service refuses it as busy (the agent started waiting for the person), the same
    /// draft is queued instead when the service keeps a queue.
    pub(super) fn send_prompt(
        &mut self,
        session: &str,
        text: String,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let attachments = match self.stage_session_attachments(session, cx) {
            Ok(list) => list,
            Err(reason) => {
                composer.update(cx, |composer, cx| {
                    composer.set_error(Some(reason.into()), cx)
                });
                return;
            }
        };
        let reply_to = self.pending_reply_ref(session, cx);
        let (display_text, wire_prompt, annotations) =
            self.prepare_prompt_payload(text, &composer, cx);
        let Some(service) = self.begin_session_call(session, SessionCall::Sending, cx) else {
            return;
        };
        let live = self.session_sends_live(session, cx);
        let can_queue = self.store.read(cx).state().agent_queues.is_some();
        let params = AgentPromptParams {
            session: session.to_owned(),
            text: display_text,
            force: live,
            attachments,
            reply_to,
            wire_prompt,
            annotations,
        };
        // The same message, for the queue, should a live send be refused as busy.
        let fallback = (live && can_queue).then(|| AgentQueueParams {
            session: params.session.clone(),
            text: params.text.clone(),
            request_id: None,
            attachments: params.attachments.clone(),
            reply_to: params.reply_to.clone(),
            wire_prompt: params.wire_prompt.clone(),
            annotations: params.annotations.clone(),
        });
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_prompt(params).await;
            match (answer, fallback) {
                (Err(refusal), Some(queued)) if refusal.code() == Some(codes::AGENT_BUSY) => {
                    let _ = shell.update(cx, |shell, cx| {
                        shell
                            .session_calls
                            .insert(id.clone(), SessionCall::Queueing);
                        cx.notify();
                    });
                    let answer = service.agent_queue(queued).await;
                    let _ = shell.update(cx, |shell, cx| {
                        shell.finish_prompt(&id, composer, answer, cx);
                    });
                }
                (answer, _) => {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.finish_prompt(&id, composer, answer, cx);
                    });
                }
            }
        })
        .detach();
    }

    /// The service's answer to a prompt or a queued prompt: an accepted one clears the draft; a refused one keeps it
    /// with the sentence.
    fn finish_prompt<T>(
        &mut self,
        session: &str,
        composer: Entity<Composer>,
        answer: Result<T, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.session_calls.remove(session);
        if answer.is_ok() {
            self.clear_session_chat_context(session, cx);
            if let Some(bucket) = self.session_attachment_bucket(session) {
                bucket.borrow_mut().clear();
            }
        }
        let clear_attachments = answer.is_ok();
        composer.update(cx, |composer, cx| match answer {
            Ok(_) => {
                composer.set_disabled_reason(None, cx);
                composer.set_error(None, cx);
                composer.set_draft("", cx);
                if clear_attachments {
                    composer.set_attachments(Vec::new(), cx);
                }
            }
            Err(refusal) => composer.set_error(Some(refusal.sentence().into()), cx),
        });
        cx.notify();
    }

    /// Queues the draft behind the busy agent. As with a prompt, the draft stays until the service accepts it.
    pub(super) fn queue_prompt(
        &mut self,
        session: &str,
        text: String,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let attachments = match self.stage_session_attachments(session, cx) {
            Ok(list) => list,
            Err(reason) => {
                composer.update(cx, |composer, cx| {
                    composer.set_error(Some(reason.into()), cx)
                });
                return;
            }
        };
        let reply_to = self.pending_reply_ref(session, cx);
        let (display_text, wire_prompt, annotations) =
            self.prepare_prompt_payload(text, &composer, cx);
        let Some(service) = self.begin_session_call(session, SessionCall::Queueing, cx) else {
            return;
        };
        let params = AgentQueueParams {
            session: session.to_owned(),
            text: display_text,
            request_id: None,
            attachments,
            reply_to,
            wire_prompt,
            annotations,
        };
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_queue(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_prompt(&id, composer, answer, cx);
            });
        })
        .detach();
    }

    /// Asks the service for what the person did in the dock. The dock changes only with the store's next read of the
    /// queue; a refusal is kept above the composer.
    pub(super) fn on_queue_event(
        &mut self,
        session: &str,
        event: &QueuedMessagesEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let prompts: Vec<QueuedPrompt> = self
            .store
            .read(cx)
            .state()
            .agent_queues
            .as_ref()
            .and_then(|queues| queues.get(session).cloned())
            .unwrap_or_default();
        if let QueuedMessagesEvent::EditInComposer(row) = event {
            let queued = prompt_id(&prompts, *row)
                .and_then(|id| prompts.iter().find(|prompt| prompt.id == id).cloned());
            if let Some(queued) = queued {
                self.edit_queued_in_composer(session, queued, service, cx);
            }
            return;
        }
        let prompt = |row: u64| prompt_id(&prompts, row);
        let call = match event {
            QueuedMessagesEvent::Edited { id, text } => prompt(*id).map(|id| QueueCall::Edit {
                id,
                text: text.to_string(),
            }),
            QueuedMessagesEvent::Removed(id) => prompt(*id).map(QueueCall::Remove),
            QueuedMessagesEvent::SendNow(id) | QueuedMessagesEvent::Retry(id) => {
                prompt(*id).map(QueueCall::SendNow)
            }
            QueuedMessagesEvent::Resume => Some(QueueCall::Resume(session.to_owned())),
            QueuedMessagesEvent::EditInComposer(_) => None,
        };
        let Some(call) = call else {
            return;
        };
        self.session_notices.remove(session);
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let (what, answer) = call.run(&service).await;
            if let Err(refusal) = answer {
                let _ = shell.update(cx, |shell, cx| {
                    shell
                        .session_notices
                        .insert(id, format!("{what}: {}", refusal.sentence()));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Edit on a queued message in edit-in-composer mode: the prompt leaves the queue through the service first, and only
    /// once the service took it out do its text and files come back to the session's composer. A refused removal (the
    /// prompt was delivered meanwhile) leaves the composer as it is and says why above it.
    fn edit_queued_in_composer(
        &mut self,
        session: &str,
        queued: QueuedPrompt,
        service: ServiceHandle,
        cx: &mut Context<Self>,
    ) {
        self.session_notices.remove(session);
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_queue_remove(&queued.id).await;
            let _ = shell.update(cx, |shell, cx| match answer {
                Ok(removed) => shell.load_queued_into_composer(&id, &removed, cx),
                Err(refusal) => {
                    shell.session_notices.insert(
                        id,
                        format!("Could not edit the queued message: {}", refusal.sentence()),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts a prompt taken out of the queue back into the composer `session` is typed into: its text (what the person
    /// typed, never the text sent to the agent) after a blank line when a draft is already there, and its files as
    /// pending attachments beside the ones already picked. A file no longer in the workspace is skipped and named above
    /// the composer. The composer takes the keyboard.
    pub(super) fn load_queued_into_composer(
        &mut self,
        session: &str,
        queued: &QueuedPrompt,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer_of_session(session, cx);
        let draft = composer.read(cx).draft(cx);
        let text = if draft.trim().is_empty() {
            queued.text.clone()
        } else {
            format!("{draft}\n\n{}", queued.text)
        };
        composer.update(cx, |composer, cx| {
            composer.set_draft(&text, cx);
            composer.request_focus(cx);
        });
        let root = self.session_workspace_root(session, cx);
        let mut present = Vec::new();
        let mut missing = Vec::new();
        for name in &queued.attachments {
            match root.as_deref().map(|root| workspace_file(root, name)) {
                Some(path) if path.is_file() => present.push(path),
                _ => missing.push(name.clone()),
            }
        }
        let mut problems = Vec::new();
        if !missing.is_empty() {
            problems.push(format!(
                "Not attached again, no longer in the workspace: {}.",
                missing.join(", ")
            ));
        }
        if let Some(bucket) = self.session_attachment_bucket(session) {
            if !present.is_empty()
                && let Err(reason) = bucket.borrow_mut().add_paths(&present)
            {
                problems.push(reason);
            }
            bucket.borrow().sync_to_composer(&composer, cx);
        }
        if !problems.is_empty() {
            self.session_notices
                .insert(session.to_owned(), problems.join(" "));
        }
        cx.notify();
    }

    /// The composer `session` is typed into: its side-question tab's, or else its session composer.
    fn composer_of_session(&mut self, session: &str, cx: &mut Context<Self>) -> Entity<Composer> {
        let side = self
            .side_questions
            .sessions
            .iter()
            .find(|sq| sq.session_id.as_deref() == Some(session))
            .map(|sq| sq.composer.clone());
        side.unwrap_or_else(|| self.session_composer(session, cx))
    }

    /// The root of the workspace `session` works in. A side-question session is unlisted and can be missing from the
    /// store after a resync: its tab knows the workspace.
    fn session_workspace_root(&self, session: &str, cx: &App) -> Option<PathBuf> {
        match self.side_questions.workspace_of_session(session) {
            Some(workspace) => self.workspace_root_for_id(workspace, cx),
            None => self.workspace_root_for_session(session, cx),
        }
    }

    /// The `seq` of the pending approval item of `session` that asks `request_id`, as the person sees it. None when the
    /// request is not pending any more: there is nothing left to answer.
    fn pending_approval_seq(&self, session: &str, request_id: &str, cx: &App) -> Option<u64> {
        let state = self.store.read(cx).state();
        let transcript = self
            .chat_transcripts
            .get(session)
            .or_else(|| state.chat.get(session))?;
        transcript.items().iter().find_map(|item| match &item.body {
            ChatItemBody::Approval(approval)
                if approval.request_id == request_id
                    && approval.state == ApprovalState::Pending =>
            {
                Some(item.seq)
            }
            _ => None,
        })
    }

    /// Sends the person's answer to a permission request of a chat session, with the `seq` of the item they saw, so an
    /// answer to a request the CLI sent again since is refused (decision 0101, D6). The item changes through the stream.
    pub(super) fn answer_transcript(
        &mut self,
        session: &str,
        action: TranscriptAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (request_id, answer) = match action {
            TranscriptAction::Answer { request_id, answer } => (request_id, answer),
            TranscriptAction::Secret { request_id, action } => {
                return self.secret_card_action(&request_id, action, cx);
            }
            TranscriptAction::Reply {
                message_id,
                speaker,
                text,
                is_excerpt,
            } => {
                return self.set_session_quote(
                    session,
                    PendingSessionQuote {
                        message_id: message_id.to_string(),
                        author: speaker.to_string(),
                        preview: text.to_string(),
                        is_excerpt,
                    },
                    window,
                    cx,
                );
            }
            TranscriptAction::SideQuestion { speaker, text, .. } => {
                return self.open_side_question(
                    session,
                    speaker.to_string(),
                    text.to_string(),
                    window,
                    cx,
                );
            }
            TranscriptAction::AnswerQuestion {
                question_id,
                answer,
            } => {
                return self.answer_question(session, &question_id, answer.to_string(), cx);
            }
            TranscriptAction::OpenFile { path, line } => {
                return self.open_transcript_file(session, &path, line, cx);
            }
            TranscriptAction::OpenAttachment { path, .. } => {
                return self.open_transcript_attachment(session, &path, window, cx);
            }
        };
        let request_id = request_id.to_string();
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(seq) = self.pending_approval_seq(session, &request_id, cx) else {
            return;
        };
        if !self.chat_answering.insert(request_id.clone()) {
            return;
        }
        let (decision, scope) = match answer {
            ApprovalAnswer::Deny => (ApprovalDecision::Deny, None),
            ApprovalAnswer::Allow => (ApprovalDecision::Allow, Some(ApprovalScope::Once)),
            ApprovalAnswer::Always => (ApprovalDecision::Allow, Some(ApprovalScope::Always)),
        };
        let params = ChatApprovalAnswerParams {
            session: session.to_owned(),
            request_id: request_id.clone(),
            decision,
            scope,
            message: None,
            seq: Some(seq),
        };
        self.session_notices.remove(session);
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_chat_answer(params).await;
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_approval(&id, &request_id, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// The service's answer to an approval. The item itself comes through the stream; a refusal says in a short note why
    /// the answer did not count.
    fn finish_approval(
        &mut self,
        session: &str,
        request_id: &str,
        answer: Result<ChatItem, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.chat_answering.remove(request_id);
        if let Err(refusal) = answer {
            let note = match refusal.code() {
                Some(chat::APPROVAL_CHANGED) => {
                    "That request changed before your answer arrived. Read it again and answer."
                        .to_owned()
                }
                Some(chat::APPROVAL_SETTLED) => "That request was already answered.".to_owned(),
                _ => format!("Could not send your answer: {}", refusal.sentence()),
            };
            self.session_notices.insert(session.to_owned(), note);
        }
        cx.notify();
    }

    /// Resolves a clicked transcript file reference inside the session's workspace or parent project
    /// (opening it in the Work Panel editor and scrolling to `line` when present). If the file is
    /// outside both roots, shows a persistent actionable toast to reveal it in the OS file explorer
    /// instead of launching it with the system opener.
    pub(super) fn open_transcript_file(
        &mut self,
        session: &str,
        raw_path: &str,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let (workspace_id, workspace_root, project_target) = {
            let state = self.store.read(cx).state();
            let Some(agent) = state.agents.iter().find(|record| record.id == session) else {
                return;
            };
            let ws = state.workspace(&agent.workspace_id);
            let root = ws.map(|ws| PathBuf::from(&ws.path));
            let project = ws
                .and_then(|ws| state.project(&ws.project_id))
                .map(|proj| (proj.id.clone(), PathBuf::from(&proj.path)));
            (agent.workspace_id.clone(), root, project)
        };
        let opened_tab_id = match resolve_workspace_file(raw_path, workspace_root.as_deref()) {
            Ok(rel_path) => Some(self.open_file_in_work_panel(&workspace_id, &rel_path, cx)),
            Err(outside_path) => {
                if let Some((project_id, project_root)) = project_target
                    && let Ok(rel_path) = resolve_workspace_file(
                        &outside_path.to_string_lossy(),
                        Some(project_root.as_path()),
                    )
                {
                    Some(self.open_project_file_in_workspace_work_panel(
                        &workspace_id,
                        &project_id,
                        &rel_path,
                        cx,
                    ))
                } else {
                    let file_name = outside_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .filter(|name| !name.is_empty())
                        .unwrap_or("File");
                    let message = format!(
                        "{file_name} is outside this workspace and cannot be opened in the Work Panel."
                    );
                    let reveal_target = outside_path;
                    Toasts::show_with_action(
                        cx,
                        ToastSpec::new(ToastKind::Info, message)
                            .with_action("Show in file explorer", false),
                        move |_, cx| {
                            reveal_path_in_file_explorer(&reveal_target, cx);
                        },
                    );
                    None
                }
            }
        };
        if let (Some(tab_id), Some(line_1_based)) = (opened_tab_id, line) {
            let target_line = line_1_based.saturating_sub(1) as usize;
            let already_loaded = self.editors.model.find(&tab_id).is_some_and(|tab| {
                !tab.loading && tab.error.is_none() && !tab.binary && !tab.too_large
            });
            let editor = self
                .editors
                .views
                .get(&tab_id)
                .map(|view| view.editor.clone());
            if let Some(editor) = editor {
                if already_loaded {
                    editor.update(cx, |ed, cx| ed.scroll_to_line(target_line, cx));
                } else if self
                    .editors
                    .model
                    .find(&tab_id)
                    .is_some_and(|tab| tab.loading)
                {
                    let done = std::rc::Rc::new(std::cell::Cell::new(false));
                    let tab_id_owned = tab_id;
                    cx.observe(&editor, move |shell, ed, cx| {
                        if done.get() {
                            return;
                        }
                        let Some(tab) = shell.editors.model.find(&tab_id_owned) else {
                            done.set(true);
                            return;
                        };
                        if tab.loading {
                            return;
                        }
                        done.set(true);
                        if tab.error.is_none() && !tab.binary && !tab.too_large {
                            ed.update(cx, |ed, cx| ed.scroll_to_line(target_line, cx));
                        }
                    })
                    .detach();
                }
            }
        }
    }

    /// Sends the user's selected answer from an interactive `massorca-question` card back to the
    /// session without clobbering any draft typed in the main composer.
    fn answer_question(
        &mut self,
        session: &str,
        question_id: &str,
        answer_text: String,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let key = (session.to_owned(), question_id.to_owned());
        if self.question_answered.contains_key(&key) || !self.question_sending.insert(key.clone()) {
            return;
        }
        let chat_turn_running = self.chat_turn_runs(session, cx);
        let should_queue =
            !chat_turn_running
                && self.store.read(cx).state().agents.iter().any(|agent| {
                    agent.id == session && session_state(agent) == AgentState::Running
                });
        self.session_notices.remove(session);
        let previous_call = self.session_calls.get(session).copied();
        if previous_call.is_none() {
            self.session_calls
                .insert(session.to_owned(), SessionCall::Sending);
        }
        cx.notify();
        let id = session.to_owned();
        let summary = summarize_answer(&answer_text);
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let prompt_params = |answer: String| AgentPromptParams {
                session: id.clone(),
                text: answer,
                force: false,
                attachments: Vec::new(),
                reply_to: None,
                wire_prompt: None,
                annotations: Vec::new(),
            };
            let queue_params = |answer: String| AgentQueueParams {
                session: id.clone(),
                text: answer,
                request_id: None,
                attachments: Vec::new(),
                reply_to: None,
                wire_prompt: None,
                annotations: Vec::new(),
            };
            let result = if chat_turn_running {
                match service.agent_chat_interrupt(&id).await {
                    Ok(_) => match service
                        .agent_prompt(prompt_params(answer_text.clone()))
                        .await
                    {
                        Ok(_) => Ok(()),
                        Err(Refusal::Failed { ref code, .. }) if code == codes::AGENT_BUSY => {
                            service
                                .agent_queue(queue_params(answer_text))
                                .await
                                .map(|_| ())
                        }
                        Err(refusal) => Err(refusal),
                    },
                    Err(Refusal::Failed { ref code, .. }) if code == codes::AGENT_NOT_LIVE => {
                        service
                            .agent_prompt(prompt_params(answer_text))
                            .await
                            .map(|_| ())
                    }
                    Err(refusal) => Err(refusal),
                }
            } else if should_queue {
                service
                    .agent_queue(queue_params(answer_text))
                    .await
                    .map(|_| ())
            } else {
                service
                    .agent_prompt(prompt_params(answer_text))
                    .await
                    .map(|_| ())
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.question_sending.remove(&key);
                if previous_call.is_none()
                    && matches!(shell.session_calls.get(&id), Some(SessionCall::Sending))
                    && !shell.question_sending.iter().any(|(sess, _)| sess == &id)
                {
                    shell.session_calls.remove(&id);
                }
                match result {
                    Ok(()) => {
                        shell.question_answered.insert(key, summary);
                    }
                    Err(refusal) => {
                        shell.session_notices.insert(
                            id.clone(),
                            format!("Could not send your answer: {}", refusal.sentence()),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Whether `session` is a chat whose agent works or waits: its Stop ends the turn and keeps the session.
    fn chat_turn_runs(&self, session: &str, cx: &App) -> bool {
        let state = self.store.read(cx).state();
        state
            .agents
            .iter()
            .find(|record| record.id == session)
            .is_some_and(|record| !is_terminal_arm(record) && session_turn_busy(record))
    }

    /// Stops what the session is doing. A chat that works gets its turn interrupted and keeps its run (decision 0101,
    /// D8); any other Stop ends the run.
    pub(super) fn stop_session(&mut self, session: &str, cx: &mut Context<Self>) {
        let interrupt = self.chat_turn_runs(session, cx);
        let Some(service) = self.begin_session_call(session, SessionCall::Stopping, cx) else {
            return;
        };
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            if interrupt {
                let answer = service.agent_chat_interrupt(&id).await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.finish_session_call(&id, "Could not stop the turn", answer, cx);
                });
            } else {
                let answer = service.agent_stop(&id).await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.finish_session_call(&id, "Could not stop the agent", answer, cx);
                });
            }
        })
        .detach();
    }

    /// Starts a new run of the ended session. The store follows the session, and the view attaches its new terminal.
    fn resume_session(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(service) = self.begin_session_call(session, SessionCall::Resuming, cx) else {
            return;
        };
        self.session_live_options.resumed(session);
        let mode = self.pending_bypass(session, cx);
        // A chat has no terminal, so its run starts with no grid.
        let chat = self.is_chat_session(session, cx);
        let grid = (!chat).then(|| self.start_grid(cx));
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_resume(&id, mode, grid).await;
            let _ = shell.update(cx, |shell, cx| shell.finish_resume(&id, answer, cx));
        })
        .detach();
    }

    fn is_chat_session(&self, session: &str, cx: &App) -> bool {
        let state = self.store.read(cx).state();
        state
            .agents
            .iter()
            .find(|record| record.id == session)
            .is_some_and(|record| !is_terminal_arm(record))
    }

    /// The service's answer to a resume. A refusal that says the saved conversation is gone replaces the reason of the
    /// ended session and offers Start a new session here; any other refusal is kept above the terminal with its reason.
    /// A resumed chat follows its transcript again from the cursor it holds: the journal carries on (decision 0101, D9).
    fn finish_resume(
        &mut self,
        session: &str,
        answer: Result<AgentSession, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.session_calls.remove(session);
        match answer {
            Ok(resumed) => {
                self.session_resume_gone.remove(session);
                if resumed.run == RunType::Chat
                    && self.chat_watched.as_deref() == Some(session)
                    && let Some(service) = &self.service
                {
                    service.watch_chat(session);
                }
            }
            Err(refusal) if refusal_says_conversation_gone(refusal.code()) => {
                self.session_resume_gone.insert(session.to_owned());
            }
            Err(refusal) => {
                self.session_notices.insert(
                    session.to_owned(),
                    format!("Could not resume the session: {}", refusal.sentence()),
                );
            }
        }
        cx.notify();
    }

    /// Starts a new session in the ended session's workspace with its agent, without the saved conversation. The
    /// service's new session opens in this view; a refusal is kept above the terminal with its reason.
    fn start_new_session(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(service) = self.begin_session_call(session, SessionCall::Starting, cx) else {
            return;
        };
        let grid = self.start_grid(cx);
        let params = {
            let state = self.store.read(cx).state();
            state
                .agents
                .iter()
                .find(|record| record.id == session)
                .map(|record| start_again_params(&record.workspace_id, &record.kind, grid))
        };
        let Some(params) = params else {
            self.session_calls.remove(session);
            cx.notify();
            return;
        };
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_start(params).await;
            let _ = shell.update(cx, |shell, cx| shell.finish_start_new(&id, answer, cx));
        })
        .detach();
    }

    /// The service's answer to Start a new session here: the new session opens, or the refusal is kept above the terminal.
    fn finish_start_new(
        &mut self,
        session: &str,
        answer: Result<AgentSession, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.session_calls.remove(session);
        match answer {
            Ok(started) => self.model.open_started_session(started.id),
            Err(refusal) => {
                self.session_notices.insert(
                    session.to_owned(),
                    format!("Could not start a new session: {}", refusal.sentence()),
                );
            }
        }
        cx.notify();
    }

    /// Asks the service to switch the session to the mode of the chip's entry `index`: at once where the kind has a
    /// live switch, else at the next resume. Picking the running mode, or the CLI's default, changes nothing.
    fn set_session_mode(&mut self, session: &str, index: usize, cx: &mut Context<Self>) {
        let mode = {
            let state = self.store.read(cx).state();
            state
                .agents
                .iter()
                .find(|record| record.id == session)
                .and_then(|record| {
                    let kind = state
                        .agent_kinds
                        .iter()
                        .find(|kind| kind.id == record.kind)?;
                    mode_to_set(&session_modes(kind, record)?, record, index)
                })
        };
        let (Some(mode), Some(service)) = (mode, self.service.clone()) else {
            cx.notify();
            return;
        };
        self.session_notices.remove(session);
        let params = AgentSetModeParams {
            session: session.to_owned(),
            permission_mode: mode,
            force: false,
        };
        let id = session.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = service.agent_set_mode(params).await;
            let _ = shell.update(cx, |shell, cx| shell.finish_set_mode(&id, answer, cx));
        })
        .detach();
        cx.notify();
    }

    /// The service's answer to a mode switch: the chip follows the session the store holds, and a refusal is kept
    /// above the composer with its reason.
    fn finish_set_mode(
        &mut self,
        session: &str,
        answer: Result<AgentModeSet, Refusal>,
        cx: &mut Context<Self>,
    ) {
        match answer {
            Ok(set) => {
                self.store.update(cx, |store, cx| {
                    store.apply(vec![StoreUpdate::AgentChanged(Box::new(set.session))], cx);
                });
            }
            Err(refusal) => {
                self.session_notices.insert(
                    session.to_owned(),
                    format!("Could not change the mode: {}", refusal.sentence()),
                );
            }
        }
        cx.notify();
    }

    /// A bypass mode the person picked for the next resume. The service carries a bypass mode into a run only when
    /// the resume names it, so Resume names it; any other pending mode the service applies by itself.
    fn pending_bypass(&self, session: &str, cx: &App) -> Option<String> {
        let state = self.store.read(cx).state();
        let record = state.agents.iter().find(|record| record.id == session)?;
        let pending = record.pending_permission_mode.as_deref()?;
        state
            .agent_kinds
            .iter()
            .find(|kind| kind.id == record.kind)?
            .permission_modes
            .iter()
            .any(|mode| mode.id == pending && mode.bypass)
            .then(|| pending.to_owned())
    }

    /// Marks a call in flight for `session`. None when one is already in flight or there is no service to ask.
    fn begin_session_call(
        &mut self,
        session: &str,
        call: SessionCall,
        cx: &mut Context<Self>,
    ) -> Option<ServiceHandle> {
        if self.session_calls.contains_key(session) {
            return None;
        }
        let service = self.service.clone()?;
        self.session_calls.insert(session.to_owned(), call);
        self.session_notices.remove(session);
        cx.notify();
        Some(service)
    }

    /// The service's answer to a stop or resume: a refusal is kept above the composer with its reason.
    fn finish_session_call<T>(
        &mut self,
        session: &str,
        what: &'static str,
        answer: Result<T, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.session_calls.remove(session);
        if let Err(refusal) = answer {
            self.session_notices.insert(
                session.to_owned(),
                format!("{what}: {}", refusal.sentence()),
            );
        }
        cx.notify();
    }

    /// Returns the terminal id currently mounted as the active `Canvas::Session` view, if any,
    /// so the Work panel avoids mounting the same `Entity<TerminalSurface>` concurrently.
    pub(super) fn session_mounted_terminal(&self, cx: &App) -> Option<String> {
        if !matches!(self.model.canvas(), Canvas::Session(_)) {
            return None;
        }
        let id = self.model.snapshot().active_session.as_deref()?;
        let state = self.store.read(cx).state();
        let session = state.agents.iter().find(|session| session.id == id)?;
        let terminal = session.terminal_id.as_deref()?;
        let has_transcript = self.chat_transcripts.contains_key(id)
            || state.chat.contains_key(id)
            || !is_terminal_arm(session);
        if has_transcript {
            return None;
        }
        let view = self.terminal_views.get(terminal)?;
        let attach_failed =
            view.failure.is_some() && session.execution.state != TerminalState::Exited;
        (!attach_failed).then(|| terminal.to_owned())
    }
}

/// A queue call the dock asked for, by prompt id or, for Resume, by session id.
enum QueueCall {
    Edit { id: String, text: String },
    Remove(String),
    SendNow(String),
    Resume(String),
}

impl QueueCall {
    /// Runs the call; the answer names what failed, for the notice.
    async fn run(self, service: &ServiceHandle) -> (&'static str, Result<(), Refusal>) {
        match self {
            Self::Edit { id, text } => (
                "Could not edit the queued message",
                service
                    .agent_queue_edit(AgentQueueEditParams { id, text })
                    .await
                    .map(drop),
            ),
            Self::Remove(id) => (
                "Could not remove the queued message",
                service.agent_queue_remove(&id).await.map(drop),
            ),
            Self::SendNow(id) => (
                "Could not send the queued message",
                service.agent_queue_send_now(&id).await.map(drop),
            ),
            Self::Resume(session) => (
                "Could not resume the queue",
                service.agent_queue_resume(&session).await.map(drop),
            ),
        }
    }
}

/// The file a queued prompt names, `name` being its path from the workspace root with `/` separators (or an absolute
/// path under the root, which `agent.queue` also takes).
fn workspace_file(root: &Path, name: &str) -> PathBuf {
    if Path::new(name).is_absolute() {
        return PathBuf::from(name);
    }
    name.split('/')
        .filter(|part| !part.is_empty())
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

/// The session's name in its header: its title, or its agent's name when it has none.
fn session_title(session: &AgentSession, kinds: &[AgentKind]) -> String {
    session
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map_or_else(|| kind_name(&session.kind, kinds), str::to_owned)
}

fn element_annotation_to_wire(ann: &ElementAnnotation) -> ChatAnnotationComment {
    let page_title = {
        let trimmed = ann.page_title.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    };
    let (preview_png_base64, preview_width, preview_height) = match &ann.preview {
        Some(preview) => match ChatAnnotationComment::encode_preview_png(preview.bytes()) {
            Ok(encoded) => (Some(encoded), Some(preview.width), Some(preview.height)),
            Err(_) => (None, None, None),
        },
        None => (None, None, None),
    };
    ChatAnnotationComment {
        label: ann.friendly_label(),
        selector: ann.selector.to_string(),
        page_url: ann.page_url.to_string(),
        page_title,
        comment: ann.comment.trim().to_owned(),
        preview_png_base64,
        preview_width,
        preview_height,
    }
}

fn normalize_lexical_components(path: &Path) -> Vec<Component<'_>> {
    let mut out: Vec<Component<'_>> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.last(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !matches!(out.last(), Some(Component::RootDir | Component::Prefix(_))) {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

fn join_forward_slashes<'a>(
    components: impl IntoIterator<Item = &'a Component<'a>>,
) -> Option<String> {
    let parts: Vec<String> = components
        .into_iter()
        .filter_map(|comp| match comp {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn strip_lexical_prefix<'a>(
    file: &'a [Component<'a>],
    root: &[Component<'a>],
) -> Option<&'a [Component<'a>]> {
    if root.is_empty() || file.len() <= root.len() {
        return None;
    }
    if file
        .iter()
        .zip(root.iter())
        .all(|(a, b)| component_eq(a, b))
    {
        Some(&file[root.len()..])
    } else {
        None
    }
}

pub(super) fn resolve_workspace_file(
    raw_path: &str,
    workspace_root: Option<&Path>,
) -> Result<String, PathBuf> {
    let trimmed = raw_path.trim();
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        if let Some(root) = workspace_root {
            if let (Ok(canon_file), Ok(canon_root)) = (
                std::fs::canonicalize(candidate),
                std::fs::canonicalize(root),
            ) && let Ok(rel) = canon_file.strip_prefix(&canon_root)
            {
                let norm = normalize_lexical_components(rel);
                if let Some(joined) = join_forward_slashes(&norm) {
                    return Ok(joined);
                }
            }
            let file_comps = normalize_lexical_components(candidate);
            let root_comps = normalize_lexical_components(root);
            if let Some(rest) = strip_lexical_prefix(&file_comps, &root_comps)
                && let Some(joined) = join_forward_slashes(rest)
            {
                return Ok(joined);
            }
        }
        return Err(candidate.to_path_buf());
    }

    let normalized_slashes = trimmed.replace('\\', "/");
    let stripped = normalized_slashes
        .strip_prefix("./")
        .unwrap_or(&normalized_slashes);
    let comps = normalize_lexical_components(Path::new(stripped));
    if let Some(root) = workspace_root
        && !root.is_absolute()
    {
        let root_comps = normalize_lexical_components(root);
        if let Some(rest) = strip_lexical_prefix(&comps, &root_comps)
            && let Some(joined) = join_forward_slashes(rest)
        {
            return Ok(joined);
        }
    }
    let escapes_root = comps
        .iter()
        .any(|comp| matches!(comp, Component::ParentDir));
    if escapes_root {
        if let Some(root) = workspace_root {
            let joined = root.join(stripped);
            let file_comps = normalize_lexical_components(&joined);
            let root_comps = normalize_lexical_components(root);
            if let Some(rest) = strip_lexical_prefix(&file_comps, &root_comps)
                && let Some(rel) = join_forward_slashes(rest)
            {
                return Ok(rel);
            }
        }
        return Err(
            workspace_root.map_or_else(|| PathBuf::from(trimmed), |root| root.join(trimmed))
        );
    }
    Ok(join_forward_slashes(&comps).unwrap_or_else(|| stripped.to_owned()))
}

fn secrets_fingerprint(secrets: &[SecretCard]) -> u64 {
    if secrets.is_empty() {
        return 0;
    }
    let mut hasher = DefaultHasher::new();
    secrets.len().hash(&mut hasher);
    for card in secrets {
        card.at_ms.hash(&mut hasher);
        if let TranscriptRow::Secret { id, secret } = &card.row {
            id.as_ref().hash(&mut hasher);
            secret.request_id.as_ref().hash(&mut hasher);
            secret.name.as_ref().hash(&mut hasher);
            secret.title.as_ref().hash(&mut hasher);
            secret.reason.as_deref().hash(&mut hasher);
            secret.scope.as_ref().hash(&mut hasher);
            match &secret.state {
                SecretState::Pending => 0u8.hash(&mut hasher),
                SecretState::Entering => 1u8.hash(&mut hasher),
                SecretState::Stored => 2u8.hash(&mut hasher),
                SecretState::Linked => 3u8.hash(&mut hasher),
                SecretState::Declined => 4u8.hash(&mut hasher),
                SecretState::Failed { reason } => {
                    5u8.hash(&mut hasher);
                    reason.as_ref().hash(&mut hasher);
                }
            }
            secret.storable.hash(&mut hasher);
            secret.host.as_ref().hash(&mut hasher);
            secret.focus.is_some().hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn question_state_fingerprint(
    session_id: &str,
    sending: &std::collections::BTreeSet<(String, String)>,
    answered: &std::collections::HashMap<(String, String), String>,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    let mut sending_count = 0usize;
    for (sess, q_id) in sending {
        if sess == session_id {
            sending_count += 1;
            q_id.hash(&mut hasher);
        }
    }
    sending_count.hash(&mut hasher);
    let mut answered_entries: Vec<(&str, &str)> = answered
        .iter()
        .filter_map(|((sess, q_id), summary)| {
            (sess == session_id).then_some((q_id.as_str(), summary.as_str()))
        })
        .collect();
    answered_entries.sort_unstable_by_key(|(q_id, _)| *q_id);
    answered_entries.len().hash(&mut hasher);
    for (q_id, summary) in answered_entries {
        q_id.hash(&mut hasher);
        summary.hash(&mut hasher);
    }
    hasher.finish()
}

fn swarm_revision(swarm: Option<&WorkspaceSwarmSnapshot>) -> u64 {
    let Some(swarm) = swarm else {
        return 0;
    };
    let mut hasher = DefaultHasher::new();
    swarm.mission.id.hash(&mut hasher);
    std::mem::discriminant(&swarm.mission.status).hash(&mut hasher);
    swarm.mission.updated_at_ms.hash(&mut hasher);
    swarm.head_seq.hash(&mut hasher);
    swarm.tasks.len().hash(&mut hasher);
    for task in &swarm.tasks {
        task.id.hash(&mut hasher);
        task.title.hash(&mut hasher);
        std::mem::discriminant(&task.status).hash(&mut hasher);
        task.ordinal.hash(&mut hasher);
        task.updated_at_ms.hash(&mut hasher);
    }
    hasher.finish()
}

fn teamwork_revision(teamwork: Option<&TeamworkSnapshot>) -> u64 {
    let Some(snapshot) = teamwork else {
        return 0;
    };
    let mut hasher = DefaultHasher::new();
    snapshot.run.id.hash(&mut hasher);
    snapshot.run.title.hash(&mut hasher);
    snapshot.run.phase.map(RunPhase::as_str).hash(&mut hasher);
    snapshot
        .run
        .pause_reason
        .map(PauseReason::as_str)
        .hash(&mut hasher);
    snapshot.dispatches.len().hash(&mut hasher);
    for dispatch in &snapshot.dispatches {
        dispatch.id.hash(&mut hasher);
        dispatch.role.as_str().hash(&mut hasher);
        dispatch.status.as_str().hash(&mut hasher);
        dispatch.finished_at_ms.hash(&mut hasher);
    }
    snapshot.gates.len().hash(&mut hasher);
    for gate in &snapshot.gates {
        gate.id.hash(&mut hasher);
        std::mem::discriminant(&gate.status).hash(&mut hasher);
    }
    snapshot.tasks.len().hash(&mut hasher);
    for task in &snapshot.tasks {
        task.id.hash(&mut hasher);
        std::mem::discriminant(&task.status).hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
impl Shell {
    pub(super) fn transcript_cache_builds(&self, session: &str) -> u64 {
        self.session_composers
            .get(session)
            .and_then(|entry| entry.transcript_cache.as_ref())
            .map_or(0, |cached| cached.builds)
    }
}

/// An agent kind's name: the service's name for it, or the desktop's own when the service does not declare it.
pub(super) fn kind_name(kind: &str, kinds: &[AgentKind]) -> String {
    kinds
        .iter()
        .find(|declared| declared.id == kind)
        .map_or_else(
            || {
                super::rail::agent_kind(agent_of_kind(kind))
                    .label()
                    .to_owned()
            },
            |declared| declared.name.clone(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent, agent_kind};
    use massorca_protocol::methods::agents::{Activity, ActivityState, PackageState};

    fn activity(state: ActivityState) -> Activity {
        Activity {
            state,
            ..crate::service::fixtures::base_activity()
        }
    }

    fn ended(id: &str) -> AgentSession {
        let mut session = agent(id, "w1", 1);
        session.execution.state = TerminalState::Exited;
        session
    }

    #[test]
    fn a_session_is_named_by_its_title_and_an_untitled_one_by_its_agent() {
        let kinds = [agent_kind("claude", "Claude Code", PackageState::Enabled)];
        let mut titled = agent("s1", "w1", 1);
        titled.title = Some("Fix the login".to_owned());
        assert_eq!(session_title(&titled, &kinds), "Fix the login");
        assert_eq!(session_title(&agent("s2", "w1", 2), &kinds), "Claude Code");
    }

    #[test]
    fn a_kind_the_service_does_not_declare_is_named_by_the_desktop() {
        let mut session = agent("s3", "w1", 3);
        session.kind = "gentle-shell".to_owned();
        assert_eq!(session_title(&session, &[]), "Gentle Shell");
    }

    #[test]
    fn a_working_or_waiting_agent_is_busy_and_an_idle_one_is_not() {
        let mut session = agent("s", "w1", 1);
        assert!(!composer_terms(&session, false, None).busy, "no report yet");
        session.activity = Some(activity(ActivityState::Working));
        assert!(composer_terms(&session, false, None).busy);
        session.activity = Some(activity(ActivityState::Waiting));
        assert!(
            composer_terms(&session, false, None).busy,
            "a question to the person still holds the run"
        );
        session.activity = Some(activity(ActivityState::Done));
        assert!(!composer_terms(&session, false, None).busy);

        // Done turn carrying a massorca-question displays Waiting in the status indicator,
        // while keeping composer Send active (not busy).
        session.result =
            Some("```massorca-question\nquestion: Which option?\n- A\n- B\n```".to_owned());
        assert_eq!(session_state(&session), AgentState::Waiting);
        assert!(!composer_terms(&session, false, None).busy);
    }

    #[test]
    fn a_live_session_holds_no_text_and_offers_no_resume() {
        let terms = composer_terms(&agent("s", "w1", 1), true, None);
        assert_eq!(
            terms,
            ComposerTerms {
                busy: false,
                reason: None,
                resume: false,
                live: false,
            }
        );
    }

    #[test]
    fn a_live_run_without_status_reports_keeps_send_as_the_primary_button() {
        let hookless = agent("s", "w1", 1);
        assert!(
            hookless.activity.is_none(),
            "a kind without status hooks never reports"
        );
        let terms = composer_terms(&hookless, false, None);
        assert!(!terms.busy, "Send stays the primary button");
        let mut working = agent("s", "w1", 1);
        working.activity = Some(activity(ActivityState::Working));
        assert!(
            composer_terms(&working, false, None).busy,
            "the composer's primary button stops a working run"
        );
    }

    #[test]
    fn an_ended_session_offers_resume_only_when_its_kind_can_resume() {
        let resumable = composer_terms(&ended("s"), true, None);
        assert_eq!(resumable.reason, Some(ENDED));
        assert!(resumable.resume);
        let stuck = composer_terms(&ended("s"), false, None);
        assert_eq!(stuck.reason, Some(ENDED_NOT_RESUMABLE));
        assert!(!stuck.resume, "one line says so and no control is offered");
    }

    #[test]
    fn a_prompt_or_a_resume_in_flight_holds_the_text_and_says_so() {
        let sending = composer_terms(&agent("s", "w1", 1), false, Some(SessionCall::Sending));
        assert_eq!(sending.reason, Some(SENDING));
        let resuming = composer_terms(&ended("s"), true, Some(SessionCall::Resuming));
        assert_eq!(resuming.reason, Some(RESUMING));
        assert!(!resuming.resume, "no second Resume while one runs");
    }

    #[test]
    fn a_stop_in_flight_leaves_the_state_to_the_service() {
        let mut session = agent("s", "w1", 1);
        session.activity = Some(activity(ActivityState::Working));
        let terms = composer_terms(&session, false, Some(SessionCall::Stopping));
        assert!(terms.busy, "the run ends when the service says so");
        assert_eq!(terms.reason, None);
    }

    #[gpui::test]
    fn session_composer_attaches_clipboard_bmp_and_dropped_files_and_stages_for_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::session_view_tests::{chat_s1, draw, kind, session_rig};
        use crate::service::fixtures::{project, workspace};
        use crate::service::{Command, StoreUpdate};
        use gpui::{ClipboardItem, Image, ImageFormat};
        use massorca_protocol::methods::agents::{PromptReceipt, ReceiptKind};
        use std::io::Cursor;

        let (mut rig, cx) = session_rig(cx, vec![kind(false)], vec![chat_s1(false)]);
        let ws_dir = tempfile::tempdir().expect("workspace tempdir");
        let mut ws = workspace("w1", "p1", "fix-login", 1);
        ws.path = ws_dir.path().to_string_lossy().into_owned();
        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "alpha")],
                workspaces: vec![ws],
            })
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("composer-attach").is_some());

        let img = image::DynamicImage::ImageRgba8(image::ImageBuffer::from_pixel(
            4,
            4,
            image::Rgba([240, 80, 40, 255]),
        ));
        let mut bmp = Vec::new();
        img.write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .expect("encode bmp");
        let gpui_bmp = Image::from_bytes(ImageFormat::Bmp, bmp);

        let ext_dir = tempfile::tempdir().expect("external tempdir");
        let ext_file = ext_dir.path().join("notes.txt");
        std::fs::write(&ext_file, b"session attachment").expect("write external txt");

        let composer = rig
            .shell
            .update(cx, |shell, cx| shell.session_composer("s1", cx));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&gpui_bmp)));
        composer.update(cx, |_, cx| {
            cx.emit(ComposerEvent::PasteFromClipboard);
            cx.emit(ComposerEvent::DroppedFiles(vec![ext_file]));
        });
        cx.run_until_parked();

        assert_eq!(composer.read_with(cx, |c, _| c.attachments().len()), 2);

        // Drain Watch command emitted during session open.
        while matches!(
            rig.script.next(),
            Some(Command::Chat(crate::service::ChatCommand::Watch { .. }))
        ) {}

        composer.update(cx, |_, cx| {
            cx.emit(ComposerEvent::Send("check this".to_owned()))
        });
        cx.run_until_parked();

        let (sent_params, reply) = match rig.script.next() {
            Some(Command::AgentPrompt { params, reply }) => (params, reply),
            Some(_) => panic!("expected AgentPrompt"),
            None => panic!("expected AgentPrompt, got None"),
        };
        assert_eq!(sent_params.text, "check this");
        assert_eq!(sent_params.attachments.len(), 2);
        assert!(
            sent_params.attachments[0]
                .path
                .starts_with(".massorca/attachments/")
        );
        assert!(sent_params.attachments[0].path.ends_with(".png"));
        assert!(
            sent_params.attachments[1]
                .path
                .starts_with(".massorca/attachments/")
        );
        assert!(sent_params.attachments[1].path.ends_with("notes.txt"));
        for att in &sent_params.attachments {
            assert!(ws_dir.path().join(&att.path).is_file());
        }

        let _ = reply.send(Ok(PromptReceipt {
            receipt: ReceiptKind::SentToChat,
            bytes: 10,
        }));
        cx.run_until_parked();
        assert_eq!(composer.read_with(cx, |c, _| c.attachments().len()), 0);
    }
}
