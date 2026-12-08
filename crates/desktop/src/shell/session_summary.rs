//! The Session summary region (D-AG-27): maps the open session's live state and transcript into
//! [`SessionSummary`] and draws `SessionSummaryCard`s inside the scrollable right column.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnyElement, App, ClipboardItem, Context, SharedString, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::agents::{AgentKind as ProtocolAgentKind, AgentSession};
use massorca_protocol::methods::chat as wire;
use massorca_protocol::methods::workspaces::Workspace;
use massorca_ui::components::agent_status::AgentState as UiAgentState;
use massorca_ui::components::delegation_tree::{DelegationNode, TreeAction};
use massorca_ui::components::plan_view::{Plan, PlanStep, StepStatus};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::session_summary_card::{
    Environment, ResultItem, SessionSummary, Subagent, SummaryAction, SummaryHandler,
    summary_column,
};
use massorca_ui::tokens::SPACE_3;

use super::Shell;
use super::rail::agent_kind;
use super::sidebar_rows::glyph_state;
use crate::model::agent_models::declared_models;
use crate::model::agent_sessions::{agent_of_kind, session_state, workspace_title};
use crate::model::canvas::Canvas;
use crate::model::chat_transcript::ChatTranscript;
use crate::model::hosts::{HostTone, host_state, last_known as format_last_known};
use crate::service::StoreState;

const LOCAL_HOST_LABEL: &str = "This PC";

/// Inputs needed to construct a [`SessionSummary`] without GPUI context.
pub(super) struct SummarySource<'a> {
    pub state: &'a StoreState,
    pub local_session_id: Option<&'a str>,
    pub remote_session: Option<(&'a str, &'a str)>,
    pub transcript: Option<&'a ChatTranscript>,
    pub now: Instant,
}

/// Builds the summary cards data for the currently active session, or an empty [`SessionSummary`]
/// when no session is open on the Canvas.
pub(super) fn build_session_summary(source: SummarySource<'_>) -> SessionSummary {
    if let Some((host, session_id)) = source.remote_session {
        return build_remote_summary(source.state, host, session_id, source.now);
    }
    let Some(session_id) = source.local_session_id else {
        return SessionSummary::default();
    };
    let Some(session) = source
        .state
        .agents
        .iter()
        .find(|agent| agent.id == session_id)
    else {
        return SessionSummary::default();
    };
    build_local_summary(source.state, session, source.transcript, source.now)
}

fn build_local_summary(
    state: &StoreState,
    session: &AgentSession,
    transcript: Option<&ChatTranscript>,
    now: Instant,
) -> SessionSummary {
    let connected = state.connection.is_connected();
    let ws = state.workspace(&session.workspace_id);
    let repository = ws
        .and_then(|workspace| state.project(&workspace.project_id))
        .map(|project| SharedString::from(project.name.clone()));
    let branch = local_branch(state, &session.workspace_id, ws, session);
    let last_known = (!connected)
        .then(|| {
            state
                .down_since
                .map(|at| format_last_known(now.saturating_duration_since(at)).into())
        })
        .flatten();
    let environment = Environment {
        host: LOCAL_HOST_LABEL.into(),
        host_state: if connected {
            UiAgentState::Done
        } else {
            UiAgentState::Unreachable
        },
        last_known,
        account: None,
        repository,
        branch,
        pipeline: None,
    };

    let (plan, subagents, results) = match transcript {
        Some(transcript) => (
            latest_plan(transcript.items()),
            collect_subagents(transcript.items()),
            collect_diff_results(transcript.items()),
        ),
        None => (None, Vec::new(), Vec::new()),
    };
    let child_sessions = build_child_sessions(
        &state.agents,
        &state.workspaces,
        &state.agent_kinds,
        &session.id,
        &session.workspace_id,
    );

    SessionSummary {
        environment: Some(environment),
        plan,
        results,
        child_sessions,
        subagents,
        stale: !connected,
        ..SessionSummary::default()
    }
}

fn build_remote_summary(
    state: &StoreState,
    host_name: &str,
    session_id: &str,
    now: Instant,
) -> SessionSummary {
    let Some(held) = state.host_sessions.get(host_name) else {
        return SessionSummary::default();
    };
    let Some(session) = held.sessions.iter().find(|agent| agent.id == session_id) else {
        return SessionSummary::default();
    };
    let host_entry = state
        .hosts
        .iter()
        .find(|entry| entry.record.name == host_name);
    let entry_state = host_entry.map(|entry| host_state(entry, now));
    let connected = held.reached
        && entry_state
            .as_ref()
            .is_none_or(|st| st.tone == HostTone::Connected);
    let last_known = (!connected)
        .then(|| {
            host_entry.and_then(|entry| {
                entry
                    .last_connected
                    .map(|at| format_last_known(now.saturating_duration_since(at)).into())
            })
        })
        .flatten();
    let ws = held
        .workspaces
        .iter()
        .find(|workspace| workspace.id == session.workspace_id);
    let branch = ws
        .and_then(|workspace| non_empty(workspace.branch.as_deref()))
        .or_else(|| non_empty(session.meta.branch.as_deref()))
        .map(Into::into);
    let repository = ws
        .and_then(|workspace| non_empty(Some(workspace.name.as_str())))
        .map(Into::into);
    let environment = Environment {
        host: host_name.to_owned().into(),
        host_state: if connected {
            UiAgentState::Done
        } else {
            UiAgentState::Unreachable
        },
        last_known,
        account: None,
        repository,
        branch,
        pipeline: None,
    };
    let child_sessions = build_child_sessions(
        &held.sessions,
        &held.workspaces,
        &[],
        &session.id,
        &session.workspace_id,
    );

    SessionSummary {
        environment: Some(environment),
        child_sessions,
        stale: !connected,
        ..SessionSummary::default()
    }
}

fn local_branch(
    state: &StoreState,
    workspace_id: &str,
    workspace: Option<&Workspace>,
    session: &AgentSession,
) -> Option<SharedString> {
    let git_branch = state
        .git
        .get(workspace_id)
        .and_then(|git| git.status.as_ref())
        .and_then(|status| status.as_ref().ok())
        .and_then(|status| non_empty(status.branch.head.as_deref()));
    git_branch
        .or_else(|| workspace.and_then(|ws| non_empty(ws.branch.as_deref())))
        .or_else(|| non_empty(session.meta.branch.as_deref()))
        .map(Into::into)
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn latest_plan(items: &[wire::ChatItem]) -> Option<Plan> {
    items.iter().rev().find_map(|item| {
        let wire::ChatItemBody::Plan { entries, document } = &item.body else {
            return None;
        };
        let steps: Vec<PlanStep> = entries
            .iter()
            .map(|entry| PlanStep::new(entry.text.clone(), plan_step_status(entry.status)))
            .collect();
        let document = document
            .as_deref()
            .map(str::trim)
            .filter(|doc| !doc.is_empty())
            .map(|doc| SharedString::from(doc.to_owned()));
        (!steps.is_empty() || document.is_some()).then_some(Plan { steps, document })
    })
}

fn plan_step_status(status: wire::PlanStatus) -> StepStatus {
    match status {
        wire::PlanStatus::Pending | wire::PlanStatus::Unknown => StepStatus::Pending,
        wire::PlanStatus::InProgress => StepStatus::InProgress,
        wire::PlanStatus::Completed => StepStatus::Done,
    }
}

fn collect_subagents(items: &[wire::ChatItem]) -> Vec<Subagent> {
    items
        .iter()
        .filter_map(|item| {
            let wire::ChatItemBody::Subagent {
                description,
                agent_type,
                status,
                ..
            } = &item.body
            else {
                return None;
            };
            let name = agent_type
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Subagent")
                .to_owned();
            Some(Subagent {
                name: name.into(),
                task: description.clone().into(),
                state: subagent_agent_state(*status),
            })
        })
        .collect()
}

fn subagent_agent_state(status: wire::SubagentStatus) -> UiAgentState {
    match status {
        wire::SubagentStatus::Running => UiAgentState::Running,
        wire::SubagentStatus::Completed => UiAgentState::Done,
        wire::SubagentStatus::Failed => UiAgentState::Error,
        wire::SubagentStatus::Interrupted | wire::SubagentStatus::Unknown => UiAgentState::Idle,
    }
}

fn collect_diff_results(items: &[wire::ChatItem]) -> Vec<ResultItem> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if let wire::ChatItemBody::Diff { path, .. } = &item.body
            && seen.insert(path.as_str())
        {
            out.push(ResultItem::File {
                path: path.clone().into(),
            });
        }
    }
    out
}

fn build_child_sessions(
    sessions: &[AgentSession],
    workspaces: &[Workspace],
    kinds: &[ProtocolAgentKind],
    parent_id: &str,
    parent_workspace_id: &str,
) -> Vec<DelegationNode> {
    let mut visited = HashSet::new();
    visited.insert(parent_id.to_owned());
    collect_child_nodes(
        sessions,
        workspaces,
        kinds,
        parent_id,
        parent_workspace_id,
        &mut visited,
    )
}

fn collect_child_nodes(
    sessions: &[AgentSession],
    workspaces: &[Workspace],
    kinds: &[ProtocolAgentKind],
    parent_id: &str,
    parent_workspace_id: &str,
    visited: &mut HashSet<String>,
) -> Vec<DelegationNode> {
    let mut direct: Vec<&AgentSession> = sessions
        .iter()
        .filter(|session| session.parent_id.as_deref() == Some(parent_id))
        .collect();
    direct.sort_by_key(|session| session.created_at_ms);

    let mut nodes = Vec::with_capacity(direct.len());
    for child in direct {
        if !visited.insert(child.id.clone()) {
            continue;
        }
        let ui_kind = agent_kind(agent_of_kind(&child.kind));
        let ui_state = glyph_state(session_state(child));
        let ws = workspaces.iter().find(|w| w.id == child.workspace_id);
        let title = non_empty(child.title.as_deref())
            .or_else(|| ws.map(workspace_title))
            .unwrap_or_else(|| format!("{} session", ui_kind.label()));
        let task = non_empty(child.meta.preview.as_deref()).unwrap_or_else(|| title.clone());
        let branch = (child.workspace_id != parent_workspace_id)
            .then(|| {
                ws.and_then(|w| non_empty(w.branch.as_deref()))
                    .or_else(|| non_empty(child.meta.branch.as_deref()))
            })
            .flatten()
            .map(Into::into);
        let model = child_model_label(child, kinds).map(Into::into);
        let nested = collect_child_nodes(
            sessions,
            workspaces,
            kinds,
            &child.id,
            &child.workspace_id,
            visited,
        );
        let mut node = DelegationNode::new(child.id.clone(), ui_kind, ui_state, title);
        node.task = task.into();
        node.model = model;
        node.branch = branch;
        node.children = nested;
        nodes.push(node);
    }
    nodes
}

fn child_model_label(session: &AgentSession, kinds: &[ProtocolAgentKind]) -> Option<String> {
    let model_id = session.meta.model.as_deref()?;
    let label = kinds
        .iter()
        .find(|kind| kind.id == session.kind)
        .and_then(|kind| {
            declared_models(kind)
                .into_iter()
                .find(|declared| declared.id == model_id)
                .map(|declared| declared.label)
        })
        .unwrap_or_else(|| model_id.to_owned());
    match non_empty(session.meta.effort.as_deref()) {
        Some(effort) => Some(format!("{label}, {effort}")),
        None => Some(label),
    }
}

/// Renders the Session summary region's scrollable column for the current Shell frame.
pub(super) fn session_summary_body(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let session_open = matches!(shell.model.canvas(), Canvas::Session(_));
    let remote_session = session_open
        .then(|| shell.model.open_remote_session())
        .flatten();
    let local_session_id = (session_open && remote_session.is_none())
        .then(|| shell.model.snapshot().active_session.as_deref())
        .flatten();
    let state = shell.store.read(cx).state();
    let transcript = local_session_id.and_then(|id| {
        shell
            .chat_transcripts
            .get(id)
            .or_else(|| state.chat.get(id))
    });
    let summary = Rc::new(build_session_summary(SummarySource {
        state,
        local_session_id,
        remote_session,
        transcript,
        now: Instant::now(),
    }));
    let action_shell = handle.clone();
    let on_action: SummaryHandler = Rc::new(move |action, _, cx| {
        let _ = action_shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(action, cx);
        });
    });
    let column = summary_column(
        summary,
        &shell.session_summary_expanded,
        &HashSet::new(),
        Some(on_action),
    );
    let content = div().p(px(SPACE_3)).child(column);
    ScrollArea::new("session-summary-scroll")
        .child(content)
        .into_any_element()
}

impl Shell {
    pub(super) fn handle_session_summary_action(
        &mut self,
        action: SummaryAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            SummaryAction::Toggle(kind) => {
                if !self.session_summary_expanded.remove(&kind) {
                    self.session_summary_expanded.insert(kind);
                }
                cx.notify();
            }
            SummaryAction::Tree(
                TreeAction::Select(id) | TreeAction::Open(id) | TreeAction::Review(id),
            ) => {
                self.open_session(&id, cx);
                cx.notify();
            }
            SummaryAction::OpenUrl(url) => cx.open_url(&url),
            SummaryAction::CopyUrl(url) => {
                cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
            }
            SummaryAction::OpenFile(path) | SummaryAction::OpenArtifact(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
            }
            SummaryAction::OpenPlan | SummaryAction::Tree(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::regions::Region;
    use crate::service::fixtures::{agent, base_activity, project, workspace};
    use crate::service::{ConnectionState, HostSessions, StoreUpdate};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::agents::{Activity, ActivityState, Execution};
    use massorca_protocol::methods::chat::{
        ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, DiffStatus, PlanEntry,
        PlanStatus, SubagentStatus,
    };
    use massorca_protocol::methods::terminals::TerminalState;
    use massorca_ui::components::agent_icon::AgentKind as UiAgentKind;
    use massorca_ui::components::session_summary_card::CardKind;

    fn chat_item(id: &str, position: u64, body: ChatItemBody) -> ChatItem {
        ChatItem {
            id: id.into(),
            seq: position,
            position,
            turn: None,
            parent: None,
            at_ms: (position as i64) * 100,
            body,
        }
    }

    fn connected_state() -> StoreState {
        StoreState {
            connection: ConnectionState::Connected {
                server: "massorca".into(),
                version: "0.1.0".into(),
            },
            projects: vec![project("p1", "massorca-rust")],
            workspaces: vec![
                workspace("w1", "p1", "main-wt", 1),
                workspace("w2", "p1", "child-wt", 2),
            ],
            ..StoreState::default()
        }
    }

    #[test]
    fn no_open_session_builds_empty_summary() {
        let state = connected_state();
        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: None,
            remote_session: None,
            transcript: None,
            now: Instant::now(),
        });
        assert!(summary.visible().is_empty());
    }

    #[test]
    fn local_session_populates_environment_plan_subagents_children_and_results() {
        let mut state = connected_state();
        let mut parent = agent("s1", "w1", 10);
        parent.kind = "claude".into();
        parent.meta.branch = Some("feat/summary".into());
        let mut child_b = agent("c2", "w2", 30);
        child_b.parent_id = Some("s1".into());
        child_b.title = Some("Second child".into());
        child_b.meta.model = Some("claude-sonnet-4-6".into());
        let mut child_a = agent("c1", "w1", 20);
        child_a.parent_id = Some("s1".into());
        child_a.title = Some("First child".into());
        child_a.activity = Some(Activity {
            state: ActivityState::Working,
            outcome: None,
            at_ms: 25,
            seen_at_ms: None,
            ..base_activity()
        });
        // Cycle guard check: malformed ancestor link back to root must not loop.
        parent.parent_id = Some("c1".into());
        state.agents = vec![parent, child_b, child_a];

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 5,
            },
            items: vec![
                chat_item(
                    "plan-old",
                    1,
                    ChatItemBody::Plan {
                        entries: vec![PlanEntry {
                            text: "Stale step".into(),
                            status: PlanStatus::Pending,
                        }],
                        document: None,
                    },
                ),
                chat_item(
                    "plan-new",
                    2,
                    ChatItemBody::Plan {
                        entries: vec![
                            PlanEntry {
                                text: "Inspect canvas".into(),
                                status: PlanStatus::Completed,
                            },
                            PlanEntry {
                                text: "Wire summary".into(),
                                status: PlanStatus::InProgress,
                            },
                        ],
                        document: None,
                    },
                ),
                chat_item(
                    "sub-1",
                    3,
                    ChatItemBody::Subagent {
                        tool_use_id: "sa1".into(),
                        description: "Audit bindings".into(),
                        agent_type: Some("Explore".into()),
                        status: SubagentStatus::Running,
                    },
                ),
                chat_item(
                    "diff-1",
                    4,
                    ChatItemBody::Diff {
                        path: "crates/desktop/src/shell/canvas.rs".into(),
                        old_path: None,
                        status: DiffStatus::Modified,
                        patch: String::new(),
                        truncated: false,
                    },
                ),
                chat_item(
                    "diff-dup",
                    5,
                    ChatItemBody::Diff {
                        path: "crates/desktop/src/shell/canvas.rs".into(),
                        old_path: None,
                        status: DiffStatus::Modified,
                        patch: String::new(),
                        truncated: false,
                    },
                ),
            ],
            has_older: false,
            latest_turn: None,
            activity: None,
        })));

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s1"),
            remote_session: None,
            transcript: Some(&transcript),
            now: Instant::now(),
        });

        let env = summary.environment.expect("environment card present");
        assert_eq!(env.host.as_ref(), LOCAL_HOST_LABEL);
        assert_eq!(env.host_state, UiAgentState::Done);
        assert_eq!(env.repository.as_deref(), Some("massorca-rust"));
        assert_eq!(env.branch.as_deref(), Some("feat/main-wt"));
        assert!(!summary.stale);

        let plan = summary.plan.expect("latest plan present");
        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.steps[0].text.as_ref(), "Inspect canvas");
        assert_eq!(plan.steps[0].status, StepStatus::Done);
        assert_eq!(plan.steps[1].status, StepStatus::InProgress);

        assert_eq!(summary.subagents.len(), 1);
        assert_eq!(summary.subagents[0].name.as_ref(), "Explore");
        assert_eq!(summary.subagents[0].state, UiAgentState::Running);

        assert_eq!(summary.child_sessions.len(), 2);
        assert_eq!(summary.child_sessions[0].id.as_ref(), "c1");
        assert_eq!(summary.child_sessions[0].state, UiAgentState::Running);
        assert_eq!(summary.child_sessions[0].agent, UiAgentKind::Claude);
        assert_eq!(summary.child_sessions[1].id.as_ref(), "c2");
        assert_eq!(
            summary.child_sessions[1].model.as_deref(),
            Some("claude-sonnet-4-6")
        );

        assert_eq!(
            summary.results,
            vec![ResultItem::File {
                path: "crates/desktop/src/shell/canvas.rs".into()
            }]
        );
    }

    #[test]
    fn remote_session_marks_unreachable_host_as_stale() {
        let mut state = connected_state();
        let mut remote = agent("r1", "rw1", 10);
        remote.execution = Execution {
            state: TerminalState::Live,
            exit: None,
        };
        let mut rw = workspace("rw1", "rp1", "api", 1);
        rw.branch = Some("release/v1".into());
        state.host_sessions.insert(
            "vps".into(),
            HostSessions {
                request: 1,
                reached: false,
                sessions: vec![remote],
                workspaces: vec![rw],
            },
        );

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: None,
            remote_session: Some(("vps", "r1")),
            transcript: None,
            now: Instant::now(),
        });

        let env = summary.environment.expect("remote environment present");
        assert_eq!(env.host.as_ref(), "vps");
        assert_eq!(env.host_state, UiAgentState::Unreachable);
        assert_eq!(env.branch.as_deref(), Some("release/v1"));
        assert!(summary.stale);
    }

    #[gpui::test]
    fn session_summary_region_renders_empty_then_session_cards_and_handles_actions(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = super::super::app_theme_tests::rig(cx);
        rig.shell.update(cx, |shell, cx| {
            shell
                .model
                .restore_open_regions(vec![Region::SessionSummary]);
            cx.notify();
        });
        super::super::app_theme_tests::draw(cx);
        assert!(
            cx.debug_bounds("region-header-Session summary").is_none(),
            "Session summary omits the region header row so only cards render"
        );
        assert!(
            cx.debug_bounds("summary-empty").is_some(),
            "with no open session, the Session summary region renders the empty state text"
        );

        let parent = agent("s1", "w1", 10);
        let mut child = agent("s2", "w1", 20);
        child.parent_id = Some("s1".into());
        child.title = Some("Child task".into());
        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "massorca")],
                workspaces: vec![workspace("w1", "p1", "main", 1)],
            })
            .unwrap();
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![parent, child]))
            .unwrap();
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s1", cx);
            cx.notify();
        });
        super::super::app_theme_tests::draw(cx);
        assert!(
            cx.debug_bounds("summary-empty").is_none(),
            "opening a session replaces the empty state with populated summary cards"
        );

        rig.shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(SummaryAction::Toggle(CardKind::Environment), cx);
        });
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                shell
                    .session_summary_expanded
                    .contains(&CardKind::Environment)
            );
        });

        rig.shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(
                SummaryAction::Tree(TreeAction::Select("s2".into())),
                cx,
            );
        });
        let _: &mut VisualTestContext = cx;
        rig.shell.read_with(cx, |shell, _| {
            assert_eq!(shell.model.snapshot().active_session.as_deref(), Some("s2"));
        });
    }
}
