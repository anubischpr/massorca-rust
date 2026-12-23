//! The Session summary region (D-AG-27): maps the open session's live state and transcript into
//! [`SessionSummary`] and draws `SessionSummaryCard`s inside the scrollable right column.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Instant, UNIX_EPOCH};

use gpui::{
    AnyElement, App, ClipboardItem, Context, SharedString, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::agents::{AgentKind as ProtocolAgentKind, AgentSession};
use massorca_protocol::methods::chat as wire;
use massorca_protocol::methods::extensions::{ExtensionItem, ExtensionSettings, ExtensionState};
use massorca_protocol::methods::projects::{ProjectComponentKind, ProjectComponentOverride};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspace_swarm::WorkspaceSwarmSnapshot;
use massorca_protocol::methods::workspaces::Workspace;
use massorca_ui::components::agent_status::AgentState as UiAgentState;
use massorca_ui::components::delegation_tree::{DelegationNode, TreeAction};
use massorca_ui::components::plan_view::{Plan, PlanStep, StepStatus};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::components::session_summary_card::{
    BackgroundTask, ChecklistItem, Connector, Environment, ResultItem, SessionSummary, Subagent,
    SummaryAction, SummaryHandler, summary_column,
};
use massorca_ui::components::task_list::TaskStatus;
use massorca_ui::tokens::SPACE_3;
use serde::Deserialize;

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
const MAX_SCAN_SETS: usize = 128;
const MAX_SCAN_JSON_BYTES: u64 = 1 << 20;
const MAX_MCP_CONFIG_BYTES: u64 = 64 * 1024;
const MAX_CACHED_SESSION_RESULTS: usize = 64;

#[derive(Clone, Debug)]
struct CachedTranscriptFiles {
    seq: u64,
    epoch: String,
    item_count: usize,
    workspace_root: PathBuf,
    created_at_ms: i64,
    files: Vec<String>,
}

thread_local! {
    static DELIVERABLE_FILES_CACHE: RefCell<HashMap<String, CachedTranscriptFiles>> =
        RefCell::new(HashMap::new());
}

/// A captured prototype direction artifact discovered on disk for a chat session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CapturedPrototypeArtifact {
    pub set_id: String,
    pub set_title: String,
    pub direction: String,
    pub version: u32,
    pub name: Option<String>,
    pub tradeoff: Option<String>,
    pub workspace_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExtractedResult {
    Url { url: String, remote: bool },
    File { path: String },
    Artifact { name: String, kind: String },
}

/// Inputs needed to construct a [`SessionSummary`] without GPUI context.
pub(super) struct SummarySource<'a> {
    pub state: &'a StoreState,
    pub local_session_id: Option<&'a str>,
    pub remote_session: Option<(&'a str, &'a str)>,
    pub transcript: Option<&'a ChatTranscript>,
    pub captured_prototypes: &'a [CapturedPrototypeArtifact],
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
    build_local_summary(
        source.state,
        session,
        source.transcript,
        source.captured_prototypes,
        source.now,
    )
}

fn build_local_summary(
    state: &StoreState,
    session: &AgentSession,
    transcript: Option<&ChatTranscript>,
    captured_prototypes: &[CapturedPrototypeArtifact],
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

    let items = transcript.map(ChatTranscript::items).unwrap_or(&[]);
    let plan = latest_plan(items);
    let swarm_snapshot = state.workspace_swarms.get(&session.id);
    let checklist = resolve_checklist(swarm_snapshot, items);
    let subagents = collect_subagents(items);
    let connectors = collect_local_connectors(state, ws, items);
    let background = collect_background_tasks(session, items);
    let workspace_root = ws.map(|workspace| Path::new(workspace.path.as_str()));
    let results = collect_results_for_session(
        session,
        workspace_root,
        transcript,
        captured_prototypes,
        false,
    );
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
        checklist,
        results,
        child_sessions,
        subagents,
        connectors,
        background,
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

fn collect_background_tasks(
    session: &AgentSession,
    items: &[wire::ChatItem],
) -> Vec<BackgroundTask> {
    let session_live = session.execution.state == TerminalState::Live;
    let mut tasks: Vec<BackgroundTask> = items
        .iter()
        .filter_map(|item| {
            let wire::ChatItemBody::ToolUse(tool) = &item.body else {
                return None;
            };
            if !is_background_tool_call(tool) {
                return None;
            }
            let state = match tool.status {
                wire::ToolStatus::Started | wire::ToolStatus::Updated => {
                    if session_live {
                        UiAgentState::Running
                    } else {
                        UiAgentState::Idle
                    }
                }
                wire::ToolStatus::Completed => UiAgentState::Done,
                wire::ToolStatus::Failed => UiAgentState::Error,
                wire::ToolStatus::Interrupted | wire::ToolStatus::Unknown => UiAgentState::Idle,
            };
            Some(BackgroundTask {
                name: background_task_label(tool).into(),
                state,
                duration: background_task_duration(tool).map(Into::into),
            })
        })
        .collect();
    tasks.sort_by_key(|task| task.state != UiAgentState::Running);
    tasks
}

/// Threshold (in ms) at or below which Antigravity `WaitMsBeforeAsync` indicates an async background command.
const ASYNC_BACKGROUND_WAIT_MS_MAX: u64 = 1_000;

fn is_background_tool_call(tool: &wire::ToolUse) -> bool {
    if tool.background {
        return true;
    }
    let name_lower = tool.name.trim().to_ascii_lowercase();
    let normalized_name = name_lower.strip_prefix("run ").unwrap_or(&name_lower);
    if matches!(
        normalized_name,
        "monitor"
            | "schedule"
            | "schedulewakeup"
            | "background"
            | "background_task"
            | "backgroundtask"
            | "run_background"
            | "start_background"
    ) {
        return true;
    }
    if has_legacy_background_flag(&tool.input_summary) {
        return true;
    }
    let input_has_async_wait = {
        let lower_in = tool.input_summary.to_ascii_lowercase();
        lower_in.contains("waitmsbeforeasync") || lower_in.contains("wait_ms_before_async")
    };
    tool.output_summary.as_deref().is_some_and(|out| {
        let lower = out.to_ascii_lowercase();
        lower.contains("running in background")
            || lower.contains("running in the background")
            || lower.contains("running as a background task")
            || lower.contains("launched in background")
            || lower.contains("background task")
            || (lower.contains("task id") && lower.contains("task-"))
            || (input_has_async_wait
                && lower.contains("duration:")
                && lower.contains("command exited"))
    })
}

fn has_legacy_background_flag(input_summary: &str) -> bool {
    let trimmed = input_summary.trim();
    if trimmed.is_empty() {
        return false;
    }
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if json["run_in_background"].as_bool().unwrap_or(false)
            || json["IsDaemon"].as_bool().unwrap_or(false)
            || json["isDaemon"].as_bool().unwrap_or(false)
            || json["background"].as_bool().unwrap_or(false)
            || json["isBackground"].as_bool().unwrap_or(false)
            || json["is_background"].as_bool().unwrap_or(false)
        {
            return true;
        }
        if json["WaitMsBeforeAsync"]
            .as_u64()
            .or_else(|| json["waitMsBeforeAsync"].as_u64())
            .or_else(|| json["wait_ms_before_async"].as_u64())
            .is_some_and(|ms| ms <= ASYNC_BACKGROUND_WAIT_MS_MAX)
        {
            return true;
        }
    }
    let compact: String = trimmed
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    compact.contains("\"run_in_background\":true")
        || compact.contains("\"isdaemon\":true")
        || compact.contains("\"background\":true")
        || compact.contains("\"isbackground\":true")
        || compact.contains("\"is_background\":true")
}

fn background_task_label(tool: &wire::ToolUse) -> String {
    let trimmed_input = tool.input_summary.trim();
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed_input) {
        for key in [
            "toolSummary",
            "command",
            "description",
            "CommandLine",
            "prompt",
            "Prompt",
        ] {
            if let Some(val) = json.get(key).and_then(|v| v.as_str()) {
                let candidate = val.trim();
                if !candidate.is_empty() {
                    return candidate.to_owned();
                }
            }
        }
    }
    if !trimmed_input.is_empty() {
        return trimmed_input.to_owned();
    }
    let name = tool.name.trim();
    if !name.is_empty() {
        name.to_owned()
    } else {
        "Background task".to_owned()
    }
}

fn background_task_duration(tool: &wire::ToolUse) -> Option<String> {
    let raw = tool.output_summary.as_deref()?;
    let text = serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|val| {
            val.get("output")
                .and_then(|v| v.as_str())
                .map(str::to_owned)
        });
    let haystack = text.as_deref().unwrap_or(raw);
    for line in haystack.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Duration:")
            .or_else(|| trimmed.strip_prefix("duration:"))
        {
            let value = rest.trim();
            if !value.is_empty() && value.len() <= 24 {
                return Some(value.to_owned());
            }
        }
    }
    None
}

/// Collects active MCP connectors for a local session by combining enabled extension MCP servers
/// (respecting `Plugin` and `Mcp` per-project overrides), `<workspace_root>/.mcp.json` servers,
/// and `mcp__<server>__<tool>` calls observed in the session transcript.
pub(super) fn collect_local_connectors(
    state: &StoreState,
    workspace: Option<&Workspace>,
    items: &[wire::ChatItem],
) -> Vec<Connector> {
    let overrides = workspace
        .and_then(|ws| state.project_component_overrides.get(&ws.project_id))
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut connectors = Vec::new();
    let mut seen = HashSet::new();

    collect_extension_connectors(state, overrides, &mut connectors, &mut seen);

    if let Some(ws) = workspace {
        for server in read_workspace_mcp_servers(Path::new(&ws.path)) {
            push_connector(&mut connectors, &mut seen, &server, &server, true, None);
        }
    }

    for item in items {
        let wire::ChatItemBody::ToolUse(tool) = &item.body else {
            continue;
        };
        if let Some(server) = parse_mcp_tool_server(&tool.name) {
            push_connector(&mut connectors, &mut seen, server, server, true, None);
        }
    }

    connectors
}

fn collect_extension_connectors(
    state: &StoreState,
    overrides: &[ProjectComponentOverride],
    connectors: &mut Vec<Connector>,
    seen: &mut HashSet<String>,
) {
    let Some(ext_read) = &state.extensions else {
        return;
    };
    let Ok(installed) = &ext_read.installed else {
        return;
    };
    let installed_by_id: HashMap<&str, &ExtensionItem> = installed
        .iter()
        .map(|item| (item.id.as_str(), item))
        .collect();

    for owner in &ext_read.history.points.owners {
        if owner.mcp_servers.is_empty() {
            continue;
        }
        if let Some(package_id) = owner.owner.strip_prefix("ext:") {
            let Some(item) = installed_by_id.get(package_id).copied() else {
                continue;
            };
            if item.state != ExtensionState::Enabled || plugin_disabled(overrides, package_id) {
                continue;
            }
            let problem = item
                .problem
                .as_ref()
                .map(|problem| problem.message.clone())
                .or_else(|| {
                    ext_read
                        .history
                        .points
                        .problems
                        .iter()
                        .find(|problem| problem.id == package_id)
                        .map(|problem| problem.message.clone())
                });

            for key in &owner.mcp_servers {
                let short = short_component_id(key);
                let override_enabled =
                    find_project_override(overrides, ProjectComponentKind::Mcp, key).or_else(
                        || find_project_override(overrides, ProjectComponentKind::Mcp, short),
                    );
                let enabled = match override_enabled {
                    Some(flag) => flag,
                    None => state
                        .package_settings
                        .get(package_id)
                        .is_none_or(|settings| mcp_server_enabled_in_settings(key, settings)),
                };
                if !enabled {
                    continue;
                }
                let display = connector_display_name(Some(item), key);
                push_connector(
                    connectors,
                    seen,
                    short,
                    &display,
                    problem.is_none(),
                    problem.clone(),
                );
            }
        } else {
            for key in &owner.mcp_servers {
                let short = short_component_id(key);
                let override_enabled =
                    find_project_override(overrides, ProjectComponentKind::Mcp, key).or_else(
                        || find_project_override(overrides, ProjectComponentKind::Mcp, short),
                    );
                if override_enabled == Some(false) {
                    continue;
                }
                let display = connector_display_name(None, key);
                push_connector(connectors, seen, short, &display, true, None);
            }
        }
    }
}

fn find_project_override(
    overrides: &[ProjectComponentOverride],
    kind: ProjectComponentKind,
    id: &str,
) -> Option<bool> {
    overrides
        .iter()
        .find(|row| row.kind == kind && row.component_id == id)
        .map(|row| row.enabled)
}

fn plugin_disabled(overrides: &[ProjectComponentOverride], package_id: &str) -> bool {
    find_project_override(overrides, ProjectComponentKind::Plugin, package_id) == Some(false)
}

fn short_component_id(key: &str) -> &str {
    key.split_once('/').map_or(key, |(_, short)| short)
}

fn connector_display_name(item: Option<&ExtensionItem>, key: &str) -> String {
    let short = short_component_id(key).trim();
    if let Some(pkg) = item {
        let pkg_name = pkg.name.trim();
        if !pkg_name.is_empty() && pkg_name.eq_ignore_ascii_case(short) {
            return pkg_name.to_owned();
        }
    }
    if !short.is_empty() {
        short.to_owned()
    } else {
        key.to_owned()
    }
}

fn mcp_server_enabled_in_settings(key: &str, settings: &ExtensionSettings) -> bool {
    if bool_ext_setting(settings, "enabled") == Some(false) {
        return false;
    }
    if ["mcp_enabled", "mcp_servers_enabled"]
        .iter()
        .any(|cat| bool_ext_setting(settings, cat) == Some(false))
    {
        return false;
    }
    let id = short_component_id(key);
    let per_item_suffix = format!("{id}_enabled");
    let per_item_prefix = format!("enable_{id}");
    bool_ext_setting(settings, &per_item_suffix) != Some(false)
        && bool_ext_setting(settings, &per_item_prefix) != Some(false)
}

fn bool_ext_setting(settings: &ExtensionSettings, key: &str) -> Option<bool> {
    settings
        .settings
        .iter()
        .find(|item| item.key == key && item.value_type == "boolean")
        .and_then(|item| item.value.as_bool())
}

#[derive(Debug, Default, Deserialize)]
struct WorkspaceMcpConfig {
    #[serde(default, rename = "mcpServers")]
    mcp_servers: BTreeMap<String, serde_json::Value>,
}

fn read_workspace_mcp_servers(workspace_root: &Path) -> Vec<String> {
    if !workspace_root.is_dir() {
        return Vec::new();
    }
    let Ok(canonical_root) = fs::canonicalize(workspace_root) else {
        return Vec::new();
    };
    let mcp_path = canonical_root.join(".mcp.json");
    if !is_safe_real_file(&canonical_root, &mcp_path) {
        return Vec::new();
    }
    let Ok(meta) = fs::metadata(&mcp_path) else {
        return Vec::new();
    };
    if meta.len() >= MAX_MCP_CONFIG_BYTES {
        return Vec::new();
    }
    let Ok(file) = fs::File::open(&mcp_path) else {
        return Vec::new();
    };
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    if file
        .take(MAX_MCP_CONFIG_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Vec::new();
    }
    if bytes.len() as u64 >= MAX_MCP_CONFIG_BYTES {
        return Vec::new();
    }
    let Ok(config) = serde_json::from_slice::<WorkspaceMcpConfig>(&bytes) else {
        return Vec::new();
    };
    config
        .mcp_servers
        .into_iter()
        .filter_map(|(name, value)| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return None;
            }
            if value.get("disabled").and_then(serde_json::Value::as_bool) == Some(true) {
                return None;
            }
            Some(trimmed.to_owned())
        })
        .collect()
}

fn parse_mcp_tool_server(tool_name: &str) -> Option<&str> {
    let rest = tool_name.trim().strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some(server)
}

fn push_connector(
    connectors: &mut Vec<Connector>,
    seen: &mut HashSet<String>,
    dedup_key: &str,
    display_name: &str,
    connected: bool,
    reason: Option<String>,
) {
    let normalized = dedup_key.trim().to_ascii_lowercase();
    let display_trimmed = display_name.trim();
    if normalized.is_empty() || display_trimmed.is_empty() {
        return;
    }
    let display_normalized = display_trimmed.to_ascii_lowercase();
    if seen.contains(&normalized) || seen.contains(&display_normalized) {
        return;
    }
    seen.insert(normalized);
    seen.insert(display_normalized);
    connectors.push(Connector {
        name: display_trimmed.to_owned().into(),
        connected,
        reason: reason.map(Into::into),
    });
}

pub(crate) use crate::model::agent_sessions::{
    TaskListToolKind, normalize_task_list_tool, resolve_session_checklist,
};

fn resolve_checklist(
    swarm_snapshot: Option<&WorkspaceSwarmSnapshot>,
    items: &[wire::ChatItem],
) -> Vec<ChecklistItem> {
    resolve_session_checklist(swarm_snapshot, items)
        .map(|list| {
            list.tasks
                .into_iter()
                .map(|task| ChecklistItem {
                    text: task.content.into(),
                    done: task.status == TaskStatus::Completed,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn collect_results_for_session(
    session: &AgentSession,
    workspace_root: Option<&Path>,
    transcript: Option<&ChatTranscript>,
    captured_prototypes: &[CapturedPrototypeArtifact],
    is_remote_host: bool,
) -> Vec<ResultItem> {
    let items = transcript.map(ChatTranscript::items).unwrap_or(&[]);
    let workspace_files = workspace_root
        .filter(|_| !items.is_empty())
        .map(|root| {
            let seq = transcript.and_then(|t| t.cursor()).map_or(0, |c| c.seq);
            let epoch = transcript
                .and_then(|t| t.cursor())
                .map_or("", |c| c.epoch.as_str());
            cached_workspace_deliverable_files(
                &session.id,
                seq,
                epoch,
                items,
                root,
                session.created_at_ms,
            )
        })
        .unwrap_or_default();

    extract_session_results_with_prototypes_and_files(
        items,
        &workspace_files,
        captured_prototypes,
        is_remote_host,
    )
    .into_iter()
    .map(|entry| match entry {
        ExtractedResult::Url { url, remote } => ResultItem::Url {
            url: url.into(),
            remote,
        },
        ExtractedResult::File { path } => ResultItem::File { path: path.into() },
        ExtractedResult::Artifact { name, kind } => ResultItem::Artifact {
            name: name.into(),
            kind: kind.into(),
        },
    })
    .collect()
}

#[cfg(test)]
fn collect_results(
    items: &[wire::ChatItem],
    captured_prototypes: &[CapturedPrototypeArtifact],
    is_remote_host: bool,
) -> Vec<ResultItem> {
    extract_session_results_with_prototypes(items, captured_prototypes, is_remote_host)
        .into_iter()
        .map(|entry| match entry {
            ExtractedResult::Url { url, remote } => ResultItem::Url {
                url: url.into(),
                remote,
            },
            ExtractedResult::File { path } => ResultItem::File { path: path.into() },
            ExtractedResult::Artifact { name, kind } => ResultItem::Artifact {
                name: name.into(),
                kind: kind.into(),
            },
        })
        .collect()
}

fn cached_workspace_deliverable_files(
    session_id: &str,
    transcript_seq: u64,
    epoch: &str,
    items: &[wire::ChatItem],
    workspace_root: &Path,
    session_created_at_ms: i64,
) -> Vec<String> {
    if let Some(cached) = DELIVERABLE_FILES_CACHE.with(|cache| {
        cache.borrow().get(session_id).and_then(|entry| {
            (entry.seq == transcript_seq
                && entry.epoch == epoch
                && entry.item_count == items.len()
                && entry.workspace_root == workspace_root
                && entry.created_at_ms == session_created_at_ms)
                .then(|| entry.files.clone())
        })
    }) {
        return cached;
    }

    let computed =
        extract_workspace_deliverable_files(items, workspace_root, session_created_at_ms);
    DELIVERABLE_FILES_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= MAX_CACHED_SESSION_RESULTS && !cache.contains_key(session_id) {
            cache.clear();
        }
        cache.insert(
            session_id.to_owned(),
            CachedTranscriptFiles {
                seq: transcript_seq,
                epoch: epoch.to_owned(),
                item_count: items.len(),
                workspace_root: workspace_root.to_path_buf(),
                created_at_ms: session_created_at_ms,
                files: computed.clone(),
            },
        );
    });
    computed
}

#[cfg(test)]
fn extract_session_results_with_prototypes(
    items: &[wire::ChatItem],
    captured_prototypes: &[CapturedPrototypeArtifact],
    is_remote_host: bool,
) -> Vec<ExtractedResult> {
    extract_session_results_with_prototypes_and_files(
        items,
        &[],
        captured_prototypes,
        is_remote_host,
    )
}

fn extract_session_results_with_prototypes_and_files(
    items: &[wire::ChatItem],
    workspace_files: &[String],
    captured_prototypes: &[CapturedPrototypeArtifact],
    is_remote_host: bool,
) -> Vec<ExtractedResult> {
    let mut results = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut seen_artifacts = HashSet::new();
    let mut captured_paths = HashSet::new();

    for artifact in captured_prototypes {
        let normalized = normalize_rel_path(&artifact.workspace_path);
        if !normalized.is_empty() {
            captured_paths.insert(normalized);
        }
    }

    for item in items {
        match &item.body {
            wire::ChatItemBody::Diff { path, .. } => {
                let normalized = normalize_rel_path(path);
                if captured_paths.contains(&normalized) {
                    continue;
                }
                if let Some(proto_kind) = prototype_kind_from_path(&normalized) {
                    push_artifact(&mut results, &mut seen_artifacts, normalized, proto_kind);
                } else if is_result_deliverable_file(&normalized) {
                    push_file(&mut results, &mut seen_files, path.clone());
                }
            }
            wire::ChatItemBody::ToolUse(tool) => {
                if !matches!(
                    tool.status,
                    wire::ToolStatus::Failed | wire::ToolStatus::Interrupted
                ) && is_execution_or_deploy_tool(&tool.name)
                    && !is_inspection_or_audit_command(&tool.input_summary)
                    && let Some(output) = tool.output_summary.as_deref()
                {
                    for url in extract_deployed_urls(output) {
                        let remote = is_remote_host && is_local_url(&url);
                        push_url(&mut results, &mut seen_urls, url, remote);
                    }
                }
            }
            wire::ChatItemBody::AssistantMessage { text, .. } => {
                for url in extract_deployed_urls(text) {
                    let remote = is_remote_host && is_local_url(&url);
                    push_url(&mut results, &mut seen_urls, url, remote);
                }
            }
            _ => {}
        }
    }

    for path in workspace_files {
        let normalized = normalize_rel_path(path);
        if !captured_paths.contains(&normalized) && prototype_kind_from_path(&normalized).is_none()
        {
            push_file(&mut results, &mut seen_files, path.clone());
        }
    }

    for artifact in captured_prototypes {
        let kind = format_prototype_artifact_kind(artifact);
        push_artifact(
            &mut results,
            &mut seen_artifacts,
            artifact.workspace_path.clone(),
            kind,
        );
    }

    results
}

#[derive(Debug, Default, Deserialize)]
struct DiskPrototypeManifest {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default, alias = "chat", alias = "chat_id")]
    session_id: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(default)]
    directions: Vec<DiskDirectionEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct DiskDirectionEntry {
    #[serde(default)]
    letter: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tradeoff: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum DiskDirectionsDoc {
    List(Vec<DiskDirectionEntry>),
    Wrapped { directions: Vec<DiskDirectionEntry> },
    Map(BTreeMap<String, DiskDirectionMeta>),
}

#[derive(Debug, Default, Deserialize)]
struct DiskDirectionMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tradeoff: Option<String>,
}

/// Discovers captured prototype direction HTML artifacts under `<workspace_root>/prototypes/` and
/// `<workspace_root>/visuals/prototypes/` belonging to `session_id` or referenced in `items`.
fn discover_session_prototype_artifacts(
    workspace_root: &Path,
    session_id: &str,
    items: &[wire::ChatItem],
) -> Vec<CapturedPrototypeArtifact> {
    if !workspace_root.is_dir() {
        return Vec::new();
    }
    let Ok(canonical_root) = fs::canonicalize(workspace_root) else {
        return Vec::new();
    };

    let mut candidates: Vec<(String, String)> = Vec::new();
    let mut seen_ids = HashSet::new();

    for container in ["prototypes", "visuals/prototypes"] {
        let container_dir = canonical_root.join(container);
        if !is_safe_real_dir(&canonical_root, &container_dir) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&container_dir) else {
            continue;
        };
        let mut ids = Vec::new();
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !is_safe_segment(&name) {
                continue;
            }
            let path = entry.path();
            if is_safe_real_dir(&canonical_root, &path) && seen_ids.insert(name.clone()) {
                ids.push(name);
            }
        }
        ids.sort_by(|a, b| b.cmp(a));
        for id in ids {
            candidates.push((container.to_owned(), id));
        }
    }

    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut artifacts = Vec::new();
    for (container, id) in candidates.into_iter().take(MAX_SCAN_SETS) {
        let folder_rel = format!("{container}/{id}");
        let set_dir = canonical_root.join(&folder_rel);
        let Some(manifest) = read_set_manifest(&canonical_root, &set_dir) else {
            continue;
        };
        if manifest.archived {
            continue;
        }
        let matches_session = manifest.session_id.as_deref() == Some(session_id)
            || items_reference_set(items, &id, &folder_rel);
        if !matches_session {
            continue;
        }

        let set_title = manifest
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                manifest
                    .prompt
                    .as_deref()
                    .and_then(|p| p.lines().find(|l| !l.trim().is_empty()))
                    .map(|l| l.trim().chars().take(60).collect())
            })
            .unwrap_or_else(|| id.clone());

        let meta_by_letter = read_direction_metadata(&canonical_root, &set_dir, &manifest);
        let versions = scan_direction_html_files(&canonical_root, &set_dir);
        for (letter, (version, file_name)) in versions {
            let meta = meta_by_letter.get(&letter);
            artifacts.push(CapturedPrototypeArtifact {
                set_id: id.clone(),
                set_title: set_title.clone(),
                direction: letter,
                version,
                name: meta.and_then(|m| m.name.clone()),
                tradeoff: meta.and_then(|m| m.tradeoff.clone()),
                workspace_path: format!("{folder_rel}/{file_name}"),
            });
        }
    }

    artifacts
}

/// Resolves a workspace-relative prototype artifact path to a safe `file://` URL if it is an
/// HTML file contained inside `<workspace_root>/prototypes/` or `visuals/prototypes/`.
fn resolve_prototype_artifact_url(workspace_root: &Path, rel_path: &str) -> Option<String> {
    let normalized = normalize_rel_path(rel_path);
    prototype_kind_from_path(&normalized)?;
    resolve_workspace_file_url(workspace_root, &normalized)
}

/// Resolves a workspace-relative file path to a safe `file://` URL if it points to an existing
/// non-symlink file contained inside `workspace_root`, stripping the Windows `\\?\` prefix.
fn resolve_workspace_file_url(workspace_root: &Path, path: &str) -> Option<String> {
    let normalized = normalize_rel_path(path);
    if !is_safe_rel_path(&normalized) {
        return None;
    }
    let root = fs::canonicalize(workspace_root).ok()?;
    let target = root.join(&normalized);
    if !is_safe_real_file(&root, &target) {
        return None;
    }
    let canonical = fs::canonicalize(target).ok()?;
    if !canonical.starts_with(&root) {
        return None;
    }
    let display = canonical.to_string_lossy().replace('\\', "/");
    let stripped = display.strip_prefix("//?/").unwrap_or(&display);
    let url = if stripped.starts_with('/') {
        format!("file://{stripped}")
    } else {
        format!("file:///{stripped}")
    };
    Some(url)
}

fn format_prototype_artifact_kind(artifact: &CapturedPrototypeArtifact) -> String {
    let mut label = format!("Prototype · Direction {}", artifact.direction);
    if let Some(name) = artifact.name.as_deref().filter(|s| !s.is_empty()) {
        label.push_str(" · ");
        label.push_str(name);
    }
    label.push_str(&format!(" (v{})", artifact.version));
    if let Some(tradeoff) = artifact.tradeoff.as_deref().filter(|s| !s.is_empty()) {
        label.push_str(" — ");
        label.push_str(tradeoff);
    }
    label
}

fn prototype_kind_from_path(normalized: &str) -> Option<String> {
    if !is_safe_rel_path(normalized) {
        return None;
    }
    let rest = normalized
        .strip_prefix("prototypes/")
        .or_else(|| normalized.strip_prefix("visuals/prototypes/"))?;
    let (_, file_name) = rest.split_once('/')?;
    if file_name.contains('/') {
        return None;
    }
    let (letter, version) = parse_direction_filename(file_name)?;
    Some(format!("Prototype · Direction {letter} (v{version})"))
}

fn parse_direction_filename(name: &str) -> Option<(String, u32)> {
    let stem = name.strip_suffix(".html")?;
    let mut chars = stem.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_uppercase() {
        return None;
    }
    let rest = chars.as_str();
    if rest.is_empty() {
        return Some((letter.to_string(), 1));
    }
    let version_str = rest.strip_prefix("-v")?;
    if version_str.is_empty() || version_str.starts_with('0') {
        return None;
    }
    let version: u32 = version_str.parse().ok()?;
    (version >= 2).then(|| (letter.to_string(), version))
}

fn items_reference_set(items: &[wire::ChatItem], set_id: &str, folder_rel: &str) -> bool {
    items.iter().any(|item| match &item.body {
        wire::ChatItemBody::UserMessage { text, .. }
        | wire::ChatItemBody::AssistantMessage { text, .. } => {
            text.contains(folder_rel) || text.contains(set_id)
        }
        wire::ChatItemBody::Diff { path, .. } => normalize_rel_path(path).starts_with(folder_rel),
        wire::ChatItemBody::ToolUse(tool) => {
            tool.input_summary.contains(folder_rel)
                || tool
                    .output_summary
                    .as_deref()
                    .is_some_and(|out| out.contains(folder_rel))
        }
        _ => false,
    })
}

fn read_set_manifest(root: &Path, set_dir: &Path) -> Option<DiskPrototypeManifest> {
    let req = read_bounded_json::<DiskPrototypeManifest>(root, &set_dir.join("request.json"));
    let man = read_bounded_json::<DiskPrototypeManifest>(root, &set_dir.join("manifest.json"));
    match (req, man) {
        (Some(mut a), Some(b)) => {
            if a.title.is_none() {
                a.title = b.title;
            }
            if a.prompt.is_none() {
                a.prompt = b.prompt;
            }
            if a.session_id.is_none() {
                a.session_id = b.session_id;
            }
            a.archived = a.archived || b.archived;
            if a.directions.is_empty() {
                a.directions = b.directions;
            }
            Some(a)
        }
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }
}

fn read_direction_metadata(
    root: &Path,
    set_dir: &Path,
    manifest: &DiskPrototypeManifest,
) -> BTreeMap<String, DiskDirectionMeta> {
    let mut by_letter: BTreeMap<String, DiskDirectionMeta> = BTreeMap::new();
    let mut apply = |entry: &DiskDirectionEntry| {
        let trimmed = entry.letter.trim();
        if trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
            let letter = trimmed.to_ascii_uppercase();
            let slot = by_letter.entry(letter).or_default();
            if let Some(name) = entry
                .name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                slot.name = Some(name.to_owned());
            }
            if let Some(tradeoff) = entry
                .tradeoff
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                slot.tradeoff = Some(tradeoff.to_owned());
            }
        }
    };
    for entry in &manifest.directions {
        apply(entry);
    }
    if let Some(doc) =
        read_bounded_json::<DiskDirectionsDoc>(root, &set_dir.join("directions.json"))
    {
        match doc {
            DiskDirectionsDoc::List(entries)
            | DiskDirectionsDoc::Wrapped {
                directions: entries,
            } => {
                for entry in &entries {
                    apply(entry);
                }
            }
            DiskDirectionsDoc::Map(map) => {
                for (letter, meta) in map {
                    apply(&DiskDirectionEntry {
                        letter,
                        name: meta.name,
                        tradeoff: meta.tradeoff,
                    });
                }
            }
        }
    }
    by_letter
}

fn scan_direction_html_files(root: &Path, set_dir: &Path) -> BTreeMap<String, (u32, String)> {
    let mut best: BTreeMap<String, (u32, String)> = BTreeMap::new();
    let Ok(entries) = fs::read_dir(set_dir) else {
        return best;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some((letter, version)) = parse_direction_filename(&name) else {
            continue;
        };
        if !is_safe_real_file(root, &entry.path()) {
            continue;
        }
        let replace = best
            .get(&letter)
            .is_none_or(|(prev_ver, _)| version > *prev_ver);
        if replace {
            best.insert(letter, (version, name));
        }
    }
    best
}

fn read_bounded_json<T: for<'de> Deserialize<'de>>(root: &Path, path: &Path) -> Option<T> {
    if !is_safe_real_file(root, path) {
        return None;
    }
    let meta = fs::metadata(path).ok()?;
    if meta.len() > MAX_SCAN_JSON_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.eq_ignore_ascii_case(".git")
        && !segment.contains(['/', '\\', ':', '\0'])
}

fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.ends_with('/')
        && !rel.contains(['\\', ':', '\0'])
        && rel.split('/').all(is_safe_segment)
}

fn normalize_rel_path(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_owned()
}

fn is_safe_real_dir(root: &Path, path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(root))
}

fn is_safe_real_file(root: &Path, path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    fs::canonicalize(path).is_ok_and(|canon| canon.starts_with(root))
}

fn push_artifact(
    results: &mut Vec<ExtractedResult>,
    seen_artifacts: &mut HashSet<(String, String)>,
    name: String,
    kind: String,
) {
    let key = (name.clone(), kind.clone());
    if seen_artifacts.insert(key) {
        results.push(ExtractedResult::Artifact { name, kind });
    }
}

fn push_url(
    results: &mut Vec<ExtractedResult>,
    seen_urls: &mut HashSet<String>,
    url: String,
    remote: bool,
) {
    if !url.is_empty() && seen_urls.insert(url.clone()) {
        results.push(ExtractedResult::Url { url, remote });
    }
}

fn push_file(results: &mut Vec<ExtractedResult>, seen_files: &mut HashSet<String>, path: String) {
    let trimmed = path.trim().to_owned();
    let normalized = normalize_rel_path(&trimmed);
    if !trimmed.is_empty() && seen_files.insert(normalized) {
        results.push(ExtractedResult::File { path: trimmed });
    }
}

fn extract_workspace_deliverable_files(
    items: &[wire::ChatItem],
    workspace_root: &Path,
    session_created_at_ms: i64,
) -> Vec<String> {
    if !workspace_root.is_dir() {
        return Vec::new();
    }
    let Ok(canonical_root) = fs::canonicalize(workspace_root) else {
        return Vec::new();
    };
    let mut validated = Vec::new();
    let mut seen = HashSet::new();

    for item in items {
        let mut texts: Vec<&str> = Vec::new();
        match &item.body {
            wire::ChatItemBody::ToolUse(tool) => {
                if tool.status != wire::ToolStatus::Completed
                    || is_read_or_search_or_web_tool(&tool.name)
                {
                    continue;
                }
                if is_write_tool(&tool.name) && !tool.input_summary.is_empty() {
                    texts.push(&tool.input_summary);
                }
                if let Some(output) = tool.output_summary.as_deref() {
                    texts.push(output);
                }
            }
            wire::ChatItemBody::AssistantMessage { text, .. } => {
                texts.push(text);
            }
            _ => continue,
        }

        for text in texts {
            for candidate in extract_deliverable_file_candidates(text) {
                if let Some(rel) = validate_workspace_deliverable_path(
                    &canonical_root,
                    &candidate,
                    session_created_at_ms,
                ) && seen.insert(rel.clone())
                {
                    validated.push(rel);
                }
            }
        }
    }

    validated
}

fn is_write_tool(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "write" | "edit" | "multiedit" | "notebookedit" | "apply_patch"
    )
}

fn is_read_or_search_or_web_tool(name: &str) -> bool {
    is_web_research_tool(name)
        || matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "read"
                | "view"
                | "view_file"
                | "grep"
                | "grep_search"
                | "glob"
                | "find_by_name"
                | "ls"
                | "list_dir"
        )
}

fn extract_deliverable_file_candidates(text: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();

    let mut push_candidate = |raw: &str| {
        let cleaned = clean_candidate_token(raw);
        if cleaned.is_empty() || is_url_like(cleaned) {
            return;
        }
        let normalized = cleaned.replace('\\', "/");
        if is_result_deliverable_file(&normalized) && seen.insert(cleaned.to_owned()) {
            candidates.push(cleaned.to_owned());
        }
    };

    for span in extract_delimited_spans(text) {
        push_candidate(span);
    }

    for line in text.lines() {
        for raw_token in line.split_whitespace() {
            let cleaned = clean_candidate_token(raw_token);
            if cleaned.is_empty() {
                continue;
            }
            push_candidate(cleaned);
            if let Some((lhs, rhs)) = cleaned.split_once('=')
                && !lhs.contains(['/', '\\'])
            {
                push_candidate(rhs);
            }
        }
    }

    candidates
}

fn extract_delimited_spans(text: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    for quote in ['`', '"', '\''] {
        let mut rest = text;
        while let Some(start) = rest.find(quote) {
            let after = &rest[start + quote.len_utf8()..];
            let Some(end) = after.find(quote) else {
                break;
            };
            let inner = &after[..end];
            if !inner.contains(['\n', '\r']) {
                spans.push(inner);
            }
            rest = &after[end + quote.len_utf8()..];
        }
    }

    let mut rest = text;
    while let Some(start) = rest.find("](") {
        let after = &rest[start + 2..];
        let Some(end) = after.find(')') else {
            break;
        };
        let target = after[..end].trim();
        let unwrapped = target
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(target);
        if !unwrapped.contains(['\n', '\r']) {
            spans.push(unwrapped);
        }
        rest = &after[end + 1..];
    }

    spans
}

fn clean_candidate_token(raw: &str) -> &str {
    raw.trim()
        .trim_start_matches([
            '(', '[', '<', '{', ',', ';', ':', '!', '?', '*', '\'', '"', '`',
        ])
        .trim_end_matches([
            '.', ',', ';', ':', ')', ']', '>', '}', '!', '?', '*', '\'', '"', '`',
        ])
        .trim()
}

fn is_url_like(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("://")
        || lower.starts_with("http:")
        || lower.starts_with("https:")
        || lower.starts_with("mailto:")
}

fn validate_workspace_deliverable_path(
    canonical_root: &Path,
    candidate: &str,
    session_created_at_ms: i64,
) -> Option<String> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\n', '\r']) || is_url_like(trimmed) {
        return None;
    }
    let normalized_for_ext = trimmed.replace('\\', "/");
    if !is_result_deliverable_file(&normalized_for_ext) {
        return None;
    }

    let raw_path = Path::new(trimmed);
    let target = if raw_path.is_absolute() || normalized_for_ext.starts_with('/') {
        raw_path.to_path_buf()
    } else {
        let rel = normalize_rel_path(trimmed);
        if !is_safe_rel_path(&rel) {
            return None;
        }
        canonical_root.join(&rel)
    };

    if !is_safe_real_file(canonical_root, &target) {
        return None;
    }
    let canonical = fs::canonicalize(&target).ok()?;
    let rel_path = canonical.strip_prefix(canonical_root).ok()?;
    let rel_str = relative_path_to_forward_slashes(rel_path)?;
    if has_excluded_deliverable_dir(&rel_str) || prototype_kind_from_path(&rel_str).is_some() {
        return None;
    }
    let meta = fs::symlink_metadata(&target).ok()?;
    if !file_modified_at_or_after(&meta, session_created_at_ms) {
        return None;
    }
    Some(rel_str)
}

fn relative_path_to_forward_slashes(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn has_excluded_deliverable_dir(rel_forward_slashes: &str) -> bool {
    let mut segments = rel_forward_slashes.split('/').peekable();
    while let Some(seg) = segments.next() {
        if segments.peek().is_none() {
            break;
        }
        if seg.eq_ignore_ascii_case(".git")
            || seg.eq_ignore_ascii_case("node_modules")
            || seg.eq_ignore_ascii_case("target")
        {
            return true;
        }
    }
    false
}

fn file_modified_at_or_after(meta: &fs::Metadata, created_at_ms: i64) -> bool {
    let Ok(modified) = meta.modified() else {
        return false;
    };
    let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
        return false;
    };
    let Ok(modified_ms) = i64::try_from(since_epoch.as_millis()) else {
        return false;
    };
    modified_ms >= created_at_ms
}

fn is_result_deliverable_file(normalized: &str) -> bool {
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return false;
    }
    let file_name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if file_name.is_empty() || file_name.starts_with('.') {
        return false;
    }
    let lower_name = file_name.to_ascii_lowercase();
    if is_config_or_lock_json(&lower_name) {
        return false;
    }
    let Some((_, ext)) = lower_name.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "pdf"
            | "md"
            | "markdown"
            | "html"
            | "htm"
            | "csv"
            | "tsv"
            | "json"
            | "jsonl"
            | "ndjson"
            | "xlsx"
            | "xlsm"
            | "xlsb"
            | "xls"
            | "docx"
            | "docm"
            | "doc"
            | "pptx"
            | "pptm"
            | "ppt"
            | "parquet"
            | "numbers"
            | "pages"
            | "key"
            | "svg"
            | "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "avif"
            | "txt"
            | "rtf"
            | "odt"
            | "ods"
            | "odp"
            | "epub"
            | "mp4"
            | "webm"
            | "mp3"
            | "wav"
            | "zip"
    )
}

fn is_config_or_lock_json(lower_name: &str) -> bool {
    if !lower_name.ends_with(".json") {
        return false;
    }
    matches!(
        lower_name,
        "package.json"
            | "package-lock.json"
            | "tsconfig.json"
            | "jsconfig.json"
            | "composer.json"
            | "deno.json"
            | "bun.json"
            | "biome.json"
            | "turbo.json"
            | "nx.json"
            | "vercel.json"
            | "netlify.json"
            | "tauri.conf.json"
            | "devcontainer.json"
            | "settings.json"
            | "launch.json"
            | "tasks.json"
            | "extensions.json"
    ) || lower_name.starts_with("tsconfig.")
}

fn is_web_research_tool(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "webfetch"
            | "web_fetch"
            | "websearch"
            | "web_search"
            | "search_web"
            | "fetch_url"
            | "read_url_content"
    )
}

fn is_execution_or_deploy_tool(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "bash"
            | "powershell"
            | "pwsh"
            | "shell"
            | "run_command"
            | "command_execution"
            | "commandexecution"
            | "execute"
            | "deploy"
            | "deploy_preview"
            | "deploy_site"
    ) {
        return true;
    }

    let is_mcp = lower.starts_with("mcp__") || lower.contains('/');
    if !is_mcp {
        return false;
    }
    let action = lower
        .rsplit(['/', '_'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(lower.as_str());
    let has_deploy_verb = lower.contains("deploy") || action == "publish";
    let is_inspection_action = [
        "get", "list", "read", "log", "logs", "status", "inspect", "describe", "ps", "search",
        "fetch", "query", "view", "check",
    ]
    .iter()
    .any(|verb| {
        lower.contains(&format!("{verb}_"))
            || lower.contains(&format!("{verb}-"))
            || lower.contains(&format!("/{verb}"))
            || action == *verb
    });
    has_deploy_verb && !is_inspection_action
}

fn is_inspection_or_audit_command(input: &str) -> bool {
    const AUDIT_COMMANDS: [&str; 12] = [
        "get-process",
        "netstat",
        "lsof",
        "get-content",
        "select-string",
        "grep",
        "rg",
        "cat",
        "curl",
        "wget",
        "lighthouse",
        "ps",
    ];
    split_command_segments(input)
        .into_iter()
        .filter_map(primary_command_in_segment)
        .any(|cmd| AUDIT_COMMANDS.contains(&cmd.as_str()))
}

fn split_command_segments(input: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let step = match bytes[i] {
            b';' | b'|' | b'\n' | b'\r' => {
                if i + 1 < bytes.len() && bytes[i] == b'|' && bytes[i + 1] == b'|' {
                    2
                } else {
                    1
                }
            }
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => 2,
            _ => {
                i += 1;
                continue;
            }
        };
        segments.push(&input[start..i]);
        i += step;
        start = i;
    }
    if start <= input.len() {
        segments.push(&input[start..]);
    }
    segments
}

fn primary_command_in_segment(segment: &str) -> Option<String> {
    const WRAPPERS: [&str; 14] = [
        "sudo",
        "env",
        "nohup",
        "time",
        "command",
        "npx",
        "pnpx",
        "bunx",
        "cmd",
        "powershell",
        "pwsh",
        "bash",
        "sh",
        "zsh",
    ];
    let mut after_shell_wrapper = false;
    for raw in segment.split_whitespace() {
        let token = raw.trim_matches(|ch: char| matches!(ch, '"' | '\'' | '`' | '(' | ')'));
        if token.is_empty() {
            continue;
        }
        if token.starts_with('-') || token.eq_ignore_ascii_case("/c") {
            continue;
        }
        if !after_shell_wrapper
            && let Some((lhs, _)) = token.split_once('=')
            && !lhs.is_empty()
            && !lhs.contains(['/', '\\'])
        {
            continue;
        }
        let base = token.rsplit(['/', '\\']).next().unwrap_or(token);
        let lower = base.to_ascii_lowercase();
        let normalized = lower.strip_suffix(".exe").unwrap_or(&lower);
        if WRAPPERS.contains(&normalized) {
            after_shell_wrapper = true;
            continue;
        }
        return Some(normalized.to_owned());
    }
    None
}

fn extract_deployed_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for line in text.lines() {
        let mut segment_start = 0;
        for (start, end, url) in extract_urls_with_spans(line) {
            let prefix = &line[segment_start..start];
            if has_valid_deployed_url_shape(&url) && segment_has_deployment_marker(prefix) {
                urls.push(url);
            }
            segment_start = end;
        }
    }
    urls
}

fn extract_urls_with_spans(line: &str) -> Vec<(usize, usize, String)> {
    let mut found = Vec::new();
    let mut cursor = 0;
    while cursor < line.len() {
        let rest = &line[cursor..];
        let next_http = rest.find("http://");
        let next_https = rest.find("https://");
        let rel_start = match (next_http, next_https) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => break,
        };
        let start = cursor + rel_start;
        let valid_boundary = start == 0
            || line[..start]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_ascii_alphanumeric());
        let after = &line[start..];
        let end_rel = after
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | '`' | '<' | '>' | ')'))
            .unwrap_or(after.len());
        let end = start + end_rel;
        let cleaned = after[..end_rel]
            .trim_end_matches(['.', ',', ';', ':', ')', ']', '>', '"', '\'', '`', '!']);
        if valid_boundary && parse_url_host_port(cleaned).is_some() {
            found.push((start, end, cleaned.to_owned()));
        }
        cursor = start + end_rel.max(1);
    }
    found
}

fn parse_url_host_port(url: &str) -> Option<(String, Option<u16>)> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    if host_port.is_empty() {
        return None;
    }
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let (host, after) = bracketed.split_once(']')?;
        if host.is_empty() {
            return None;
        }
        let port = if let Some(port_str) = after.strip_prefix(':') {
            Some(port_str.parse::<u16>().ok()?)
        } else if after.is_empty() {
            None
        } else {
            return None;
        };
        return Some((host.to_ascii_lowercase(), port));
    }
    if let Some((host, port_str)) = host_port.rsplit_once(':') {
        if host.is_empty() {
            return None;
        }
        let port = port_str.parse::<u16>().ok()?;
        Some((host.to_ascii_lowercase(), Some(port)))
    } else {
        Some((host_port.to_ascii_lowercase(), None))
    }
}

fn is_local_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
}

fn is_local_url(url: &str) -> bool {
    parse_url_host_port(url).is_some_and(|(host, _)| is_local_host(&host))
}

fn has_valid_deployed_url_shape(url: &str) -> bool {
    let Some((host, port)) = parse_url_host_port(url) else {
        return false;
    };
    if is_local_host(&host) {
        return port.is_some();
    }
    !host.eq_ignore_ascii_case("ngrok.com") && !host.to_ascii_lowercase().ends_with(".ngrok.com")
}

fn segment_has_deployment_marker(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    let trimmed = lower.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("curl ")
        || trimmed.contains("wget ")
        || trimmed.contains("git clone")
        || trimmed.contains("fetch ")
        || trimmed.contains("eaddrinuse")
        || trimmed.contains("address already in use")
        || trimmed.contains("already running")
    {
        return false;
    }
    const MARKERS: [&str; 26] = [
        "deployed to",
        "deployed at",
        "deployment url",
        "deployment:",
        "deployment ready",
        "deploy url",
        "preview url",
        "preview:",
        "preview at",
        "preview ready",
        "preview available",
        "live url",
        "live at",
        "live preview",
        "production url",
        "production:",
        "staging url",
        "staging:",
        "app url",
        "running at",
        "listening on",
        "listening at",
        "serving at",
        "serving on",
        "ready in",
        "started server",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    has_label_marker(&lower, "local:") || has_label_marker(&lower, "network:")
}

fn has_label_marker(lower: &str, label: &str) -> bool {
    let mut search_from = 0;
    while let Some(rel_idx) = lower[search_from..].find(label) {
        let idx = search_from + rel_idx;
        let boundary_ok = idx == 0
            || lower[..idx]
                .chars()
                .next_back()
                .is_some_and(|ch| !ch.is_ascii_alphanumeric() && ch != '_');
        if boundary_ok {
            return true;
        }
        search_from = idx + label.len();
    }
    false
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

/// Whether a session is a hidden worker of its parent: an unlisted child that is not a side question, such as a
/// Swarm worker or verifier, a Boost challenger or a child started with `massorca agent delegate --unlisted`.
fn is_hidden_worker(session: &AgentSession) -> bool {
    session.unlisted && session.side_question_of.is_none()
}

/// Where a worker sorts among its siblings: running and waiting first, then failed, then finished.
fn worker_rank(state: UiAgentState) -> u8 {
    match state {
        UiAgentState::Error => 1,
        UiAgentState::Done => 2,
        _ => 0,
    }
}

/// The children of `parent_id` as tree nodes: the listed children by creation time, then the hidden workers, running
/// and waiting first, then failed, then finished, each by creation time. Archived children and side questions stay
/// out. A worker is marked as one and does not open, since the Canvas opens only the sessions the Sidebar lists.
fn collect_child_nodes(
    sessions: &[AgentSession],
    workspaces: &[Workspace],
    kinds: &[ProtocolAgentKind],
    parent_id: &str,
    parent_workspace_id: &str,
    visited: &mut HashSet<String>,
) -> Vec<DelegationNode> {
    let mut direct: Vec<(&AgentSession, UiAgentState)> = sessions
        .iter()
        .filter(|session| {
            session.parent_id.as_deref() == Some(parent_id)
                && !session.archived
                && (!session.unlisted || is_hidden_worker(session))
        })
        .map(|session| (session, glyph_state(session_state(session))))
        .collect();
    direct.sort_by_key(|(session, state)| {
        let rank = if session.unlisted {
            1 + worker_rank(*state)
        } else {
            0
        };
        (rank, session.created_at_ms)
    });

    let mut nodes = Vec::with_capacity(direct.len());
    for (child, ui_state) in direct {
        if !visited.insert(child.id.clone()) {
            continue;
        }
        let ui_kind = agent_kind(agent_of_kind(&child.kind));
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
        if child.unlisted {
            node.worker = true;
            node.navigable = false;
            node.role = Some("Worker".into());
        }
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
    let captured_prototypes = local_session_id
        .and_then(|id| {
            let session = state.agents.iter().find(|agent| agent.id == id)?;
            let ws_path = &state.workspace(&session.workspace_id)?.path;
            let items = transcript.map(ChatTranscript::items).unwrap_or(&[]);
            Some(discover_session_prototype_artifacts(
                Path::new(ws_path),
                id,
                items,
            ))
        })
        .unwrap_or_default();
    let summary = Rc::new(build_session_summary(SummarySource {
        state,
        local_session_id,
        remote_session,
        transcript,
        captured_prototypes: &captured_prototypes,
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
    div()
        .debug_selector(|| "session-summary-body".to_owned())
        .flex_1()
        .min_h_0()
        .w_full()
        .child(ScrollArea::new("session-summary-scroll").child(content))
        .into_any_element()
}

impl Shell {
    fn active_session_workspace_path(&self, cx: &App) -> Option<String> {
        let id = self.model.snapshot().active_session.as_deref()?;
        let state = self.store.read(cx).state();
        state
            .agents
            .iter()
            .find(|record| record.id == id)
            .and_then(|record| state.workspace(&record.workspace_id))
            .map(|ws| ws.path.clone())
    }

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
            SummaryAction::OpenFile(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                if let Some(session_id) = self.model.snapshot().active_session.clone() {
                    self.open_transcript_file(&session_id, &path, None, cx);
                }
            }
            SummaryAction::OpenArtifact(path) => {
                cx.write_to_clipboard(ClipboardItem::new_string(path.to_string()));
                if let Some(url) = self
                    .active_session_workspace_path(cx)
                    .as_deref()
                    .and_then(|ws| resolve_prototype_artifact_url(Path::new(ws), &path))
                {
                    cx.open_url(&url);
                }
            }
            SummaryAction::StopBackgroundTask(_index) => {
                self.stop_active_session_background_task(cx);
            }
            SummaryAction::OpenPlan | SummaryAction::Tree(_) => {}
        }
    }

    fn stop_active_session_background_task(&mut self, cx: &mut Context<Self>) {
        let Some(session_id) = self.model.snapshot().active_session.clone() else {
            return;
        };
        let Some(service) = self.service.clone() else {
            return;
        };
        let is_chat = self
            .store
            .read(cx)
            .state()
            .agents
            .iter()
            .find(|record| record.id == session_id)
            .is_some_and(|record| record.run == wire::RunType::Chat);
        cx.spawn(async move |_, _| {
            if is_chat {
                let _ = service.agent_chat_interrupt(&session_id).await;
            } else {
                let _ = service.agent_stop(&session_id).await;
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::regions::Region;
    use crate::service::fixtures::{agent, base_activity, project, workspace};
    use crate::service::{ConnectionState, HostSessions, StoreUpdate};
    use gpui::{TestAppContext, VisualTestContext};
    use massorca_protocol::methods::agents::{Activity, ActivityState, Execution, Outcome};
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
            captured_prototypes: &[],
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
                    "diff-code",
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
                    "diff-1",
                    5,
                    ChatItemBody::Diff {
                        path: "reports/summary.md".into(),
                        old_path: None,
                        status: DiffStatus::Added,
                        patch: String::new(),
                        truncated: false,
                    },
                ),
                chat_item(
                    "diff-dup",
                    6,
                    ChatItemBody::Diff {
                        path: "reports/summary.md".into(),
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
            captured_prototypes: &[],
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
                path: "reports/summary.md".into()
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
            captured_prototypes: &[],
            now: Instant::now(),
        });

        let env = summary.environment.expect("remote environment present");
        assert_eq!(env.host.as_ref(), "vps");
        assert_eq!(env.host_state, UiAgentState::Unreachable);
        assert_eq!(env.branch.as_deref(), Some("release/v1"));
        assert!(summary.stale);
    }

    #[test]
    fn local_session_merges_checklist_and_prototype_results() {
        let mut state = connected_state();
        state.agents = vec![agent("s1", "w1", 10)];

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 2,
            },
            items: vec![
                chat_item(
                    "chk-1",
                    1,
                    ChatItemBody::AssistantMessage {
                        text: "```massorca-checklist\ntitle: Release\n- [x] Run tests\n- [ ] Build app\n```"
                            .into(),
                        state: massorca_protocol::methods::chat::MessageState::Completed,
                    },
                ),
                chat_item(
                    "msg-2",
                    2,
                    ChatItemBody::AssistantMessage {
                        text: "Preview ready at http://localhost:3000/demo".into(),
                        state: massorca_protocol::methods::chat::MessageState::Completed,
                    },
                ),
            ],
            has_older: false,
            latest_turn: None,
            activity: None,
        })));

        let prototypes = vec![CapturedPrototypeArtifact {
            set_id: "proto-1".into(),
            set_title: "Checkout".into(),
            direction: "a".into(),
            version: 1,
            name: Some("Direction A".into()),
            tradeoff: None,
            workspace_path: "prototypes/proto-1/A.html".into(),
        }];

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s1"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &prototypes,
            now: Instant::now(),
        });

        assert_eq!(summary.checklist.len(), 2);
        assert_eq!(summary.checklist[0].text.as_ref(), "Run tests");
        assert!(summary.checklist[0].done);
        assert!(!summary.checklist[1].done);
        assert!(summary.results.iter().any(|item| matches!(
            item,
            ResultItem::Url { url, .. } if url.as_ref() == "http://localhost:3000/demo"
        )));
        assert!(summary.results.iter().any(|item| matches!(
            item,
            ResultItem::Artifact { kind, .. } if kind.as_ref().starts_with("Prototype")
        )));
    }

    #[test]
    fn discovers_captured_prototype_artifacts_and_resolves_file_url() {
        let dir = tempfile::tempdir().expect("tempdir");
        let set_dir = dir.path().join("prototypes").join("set-1");
        fs::create_dir_all(&set_dir).expect("create set dir");
        fs::write(
            set_dir.join("manifest.json"),
            r#"{"title":"Checkout","session_id":"s1"}"#,
        )
        .expect("write manifest");
        fs::write(set_dir.join("A.html"), "<html></html>").expect("write A.html");

        let found = discover_session_prototype_artifacts(dir.path(), "s1", &[]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].workspace_path, "prototypes/set-1/A.html");
        let url = resolve_prototype_artifact_url(dir.path(), &found[0].workspace_path)
            .expect("resolves file url");
        assert!(url.starts_with("file://"));
        assert!(url.ends_with("prototypes/set-1/A.html"));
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
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                !shell.model().region_visible(Region::SessionSummary),
                "Session summary stays hidden until a session is open (Wave 1 gating)"
            );
        });
        assert!(
            cx.debug_bounds("summary-empty").is_none(),
            "with no open session, the Session summary region stays hidden"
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
                SummaryAction::OpenFile("reports/q4.csv".into()),
                cx,
            );
        });
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("reports/q4.csv".to_owned())
        );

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

    #[test]
    fn child_sessions_exclude_archived_children_and_side_questions_but_keep_hidden_workers() {
        let mut state = connected_state();
        let parent = agent("s1", "w1", 10);
        let mut active_child = agent("c-active", "w1", 20);
        active_child.parent_id = Some("s1".into());
        active_child.kind = "codex".into();
        active_child.title = Some("Visible child".into());

        let mut archived_child = agent("c-archived", "w1", 25);
        archived_child.parent_id = Some("s1".into());
        archived_child.kind = "codex".into();
        archived_child.archived = true;
        archived_child.title = Some("Hidden archived child".into());

        let mut unlisted_child = agent("c-unlisted", "w1", 30);
        unlisted_child.parent_id = Some("s1".into());
        unlisted_child.kind = "claude".into();
        unlisted_child.unlisted = true;
        unlisted_child.side_question_of = Some("s1".into());
        unlisted_child.title = Some("Side question".into());

        let mut worker = agent("c-worker", "w1", 35);
        worker.parent_id = Some("s1".into());
        worker.kind = "claude".into();
        worker.unlisted = true;
        worker.title = Some("Swarm worker".into());

        let mut archived_worker = agent("c-archived-worker", "w1", 40);
        archived_worker.parent_id = Some("s1".into());
        archived_worker.unlisted = true;
        archived_worker.archived = true;

        state.agents = vec![
            parent,
            active_child,
            archived_child,
            unlisted_child,
            worker,
            archived_worker,
        ];

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s1"),
            remote_session: None,
            transcript: None,
            captured_prototypes: &[],
            now: Instant::now(),
        });

        let ids: Vec<&str> = summary
            .child_sessions
            .iter()
            .map(|node| node.id.as_ref())
            .collect();
        assert_eq!(ids, vec!["c-active", "c-worker"]);
        assert!(!summary.child_sessions[0].worker);
        assert!(summary.child_sessions[0].navigable);
        let worker = &summary.child_sessions[1];
        assert!(worker.worker);
        assert!(
            !worker.navigable,
            "the Canvas cannot open an unlisted session"
        );
        assert_eq!(worker.title.as_ref(), "Swarm worker");
        assert_eq!(worker.role.as_deref(), Some("Worker"));
        assert_eq!(worker.agent, UiAgentKind::Claude);
    }

    fn worker_of(parent: &str, id: &str, workspace: &str, created: i64) -> AgentSession {
        let mut session = agent(id, workspace, created);
        session.parent_id = Some(parent.into());
        session.unlisted = true;
        session.title = Some(format!("Task {id}"));
        session
    }

    fn reporting_worker(
        parent: &str,
        id: &str,
        created: i64,
        state: ActivityState,
        outcome: Option<Outcome>,
    ) -> AgentSession {
        let mut session = worker_of(parent, id, "w1", created);
        session.activity = Some(Activity {
            state,
            outcome,
            at_ms: created + 1,
            seen_at_ms: None,
            ..base_activity()
        });
        session
    }

    fn summary_of(state: &StoreState, session: &str) -> SessionSummary {
        build_session_summary(SummarySource {
            state,
            local_session_id: Some(session),
            remote_session: None,
            transcript: None,
            captured_prototypes: &[],
            now: Instant::now(),
        })
    }

    #[test]
    fn a_hidden_worker_shows_its_state_kind_model_and_other_worktree_branch() {
        let mut state = connected_state();
        state.workspaces[1].branch = Some("swarm/worker-1".into());
        let mut worker = reporting_worker("s1", "w-1", 20, ActivityState::Working, None);
        worker.workspace_id = "w2".into();
        worker.kind = "codex".into();
        worker.meta.model = Some("gpt-5.5".into());
        worker.meta.effort = Some("high".into());
        state.agents = vec![agent("s1", "w1", 10), worker];

        let summary = summary_of(&state, "s1");
        let node = &summary.child_sessions[0];
        assert_eq!(node.state, UiAgentState::Running);
        assert_eq!(node.agent, UiAgentKind::Codex);
        assert_eq!(node.title.as_ref(), "Task w-1");
        assert_eq!(node.model.as_deref(), Some("gpt-5.5, high"));
        assert_eq!(node.branch.as_deref(), Some("swarm/worker-1"));
    }

    #[test]
    fn a_listed_childs_hidden_worker_hangs_under_it() {
        let mut state = connected_state();
        let mut child = agent("c1", "w1", 20);
        child.parent_id = Some("s1".into());
        let nested = reporting_worker("c1", "w-nested", 30, ActivityState::Working, None);
        let mut side_question = worker_of("c1", "sq", "w1", 40);
        side_question.side_question_of = Some("c1".into());
        state.agents = vec![agent("s1", "w1", 10), child, nested, side_question];

        let summary = summary_of(&state, "s1");
        assert_eq!(summary.child_sessions.len(), 1);
        let under: Vec<&str> = summary.child_sessions[0]
            .children
            .iter()
            .map(|node| node.id.as_ref())
            .collect();
        assert_eq!(under, vec!["w-nested"]);
        assert!(summary.child_sessions[0].children[0].worker);
    }

    #[test]
    fn workers_sort_active_then_failed_then_finished_each_by_creation_after_listed_children() {
        let mut state = connected_state();
        let mut listed = agent("listed", "w1", 90);
        listed.parent_id = Some("s1".into());
        state.agents = vec![
            agent("s1", "w1", 10),
            reporting_worker(
                "s1",
                "done-a",
                20,
                ActivityState::Done,
                Some(Outcome::Success),
            ),
            reporting_worker(
                "s1",
                "fail-a",
                30,
                ActivityState::Done,
                Some(Outcome::Failure),
            ),
            reporting_worker("s1", "run-b", 50, ActivityState::Working, None),
            reporting_worker("s1", "wait-a", 40, ActivityState::Waiting, None),
            reporting_worker(
                "s1",
                "done-b",
                15,
                ActivityState::Done,
                Some(Outcome::Success),
            ),
            listed,
        ];

        let summary = summary_of(&state, "s1");
        let ids: Vec<&str> = summary
            .child_sessions
            .iter()
            .map(|node| node.id.as_ref())
            .collect();
        assert_eq!(
            ids,
            vec!["listed", "wait-a", "run-b", "fail-a", "done-b", "done-a"]
        );
    }

    #[test]
    fn past_six_finished_workers_the_card_keeps_the_active_and_three_latest_finished() {
        use massorca_ui::components::delegation_tree::{
            DEPTH_LIMIT, Row, node_at, rows, rows_with_finished,
        };

        let mut state = connected_state();
        let mut agents = vec![
            agent("s1", "w1", 10),
            reporting_worker("s1", "run", 100, ActivityState::Working, None),
            reporting_worker(
                "s1",
                "fail",
                101,
                ActivityState::Done,
                Some(Outcome::Failure),
            ),
        ];
        agents.extend((0..8).map(|i| {
            reporting_worker(
                "s1",
                &format!("done-{i}"),
                20 + i,
                ActivityState::Done,
                Some(Outcome::Success),
            )
        }));
        state.agents = agents;

        let summary = summary_of(&state, "s1");
        assert_eq!(summary.child_sessions.len(), 10);
        let shown = rows(
            &summary.child_sessions,
            &HashSet::new(),
            &HashSet::new(),
            DEPTH_LIMIT,
        );
        let ids: Vec<String> = shown
            .iter()
            .filter_map(|row| match row {
                Row::Node { path, .. } => {
                    node_at(&summary.child_sessions, path).map(|node| node.id.to_string())
                }
                _ => None,
            })
            .collect();
        assert_eq!(ids, vec!["run", "fail", "done-5", "done-6", "done-7"]);
        assert_eq!(
            shown.last(),
            Some(&Row::FinishedMore {
                path: Vec::new(),
                depth: 0,
                hidden: 5
            })
        );
        let open: HashSet<SharedString> = [SharedString::default()].into_iter().collect();
        assert_eq!(
            rows_with_finished(
                &summary.child_sessions,
                &HashSet::new(),
                &HashSet::new(),
                &open,
                DEPTH_LIMIT
            )
            .len(),
            10
        );
    }

    #[test]
    fn the_child_sessions_header_counts_running_workers_nested_ones_included() {
        let mut state = connected_state();
        let mut child = agent("c1", "w1", 20);
        child.parent_id = Some("s1".into());
        state.agents = vec![
            agent("s1", "w1", 10),
            child,
            reporting_worker("s1", "run-1", 30, ActivityState::Working, None),
            reporting_worker("c1", "run-2", 40, ActivityState::Working, None),
            reporting_worker(
                "s1",
                "done-1",
                50,
                ActivityState::Done,
                Some(Outcome::Success),
            ),
        ];

        let summary = summary_of(&state, "s1");
        assert_eq!(
            summary.value(CardKind::ChildSessions).as_deref(),
            Some("4 · 2 working")
        );
        state
            .agents
            .retain(|session| session.id != "run-1" && session.id != "run-2");
        let idle = summary_of(&state, "s1");
        assert_eq!(
            idle.value(CardKind::ChildSessions).as_deref(),
            Some("2 · 0 working")
        );
    }

    #[test]
    fn results_file_filtering_excludes_code_config_lock_and_scripts_and_keeps_deliverables() {
        let excluded = [
            "src/lib.rs",
            "web/app.ts",
            "web/App.tsx",
            "web/index.js",
            "web/View.jsx",
            "scripts/build.mjs",
            "scripts/check.cjs",
            "tools/run.py",
            "cmd/main.go",
            "src/App.java",
            "src/Main.kt",
            "src/Program.cs",
            "native/core.cpp",
            "native/core.c",
            "native/core.h",
            "styles/main.css",
            "styles/theme.scss",
            "Cargo.toml",
            "config/app.yaml",
            ".github/workflows/ci.yml",
            "Cargo.lock",
            "tmp/helper.sh",
            "tmp/deploy.ps1",
            "tmp/run.bat",
            "package.json",
            "package-lock.json",
            "tsconfig.json",
            "tsconfig.app.json",
            ".gitignore",
            "Makefile",
        ];
        let kept = [
            "reports/q4.pdf",
            "docs/release.md",
            "dist/report.html",
            "exports/metrics.csv",
            "exports/data.json",
            "reports/budget.xlsx",
            "reports/macros.xlsm",
            "reports/binary.xlsb",
            "docs/proposal.docx",
            "docs/macros.docm",
            "decks/pitch.pptx",
            "decks/macros.pptm",
            "warehouse/events.parquet",
            "sheets/forecast.numbers",
            "docs/memo.pages",
            "decks/keynote.key",
            "assets/architecture.svg",
            "screenshots/home.png",
            "photos/hero.jpg",
            "images/banner.webp",
        ];

        let mut items = Vec::new();
        for (idx, path) in excluded.iter().chain(kept.iter()).enumerate() {
            items.push(chat_item(
                &format!("diff-{idx}"),
                idx as u64 + 1,
                ChatItemBody::Diff {
                    path: (*path).into(),
                    old_path: None,
                    status: DiffStatus::Added,
                    patch: String::new(),
                    truncated: false,
                },
            ));
        }

        let results = collect_results(&items, &[], false);
        let paths: Vec<&str> = results
            .iter()
            .filter_map(|item| match item {
                ResultItem::File { path } => Some(path.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(paths, kept);
    }

    #[test]
    fn results_url_filtering_requires_positive_markers_and_execution_allowlist() {
        let items = vec![
            chat_item(
                "msg-1",
                1,
                ChatItemBody::AssistantMessage {
                    text: concat!(
                        "I checked https://docs.rs/tokio and https://github.com/org/repo/pull/42.\n",
                        "Also visited https://docs.ngrok.com and bare http://localhost.\n",
                        "Unrelated running app: http://localhost:3000/app and http://127.0.0.1:8080/health\n",
                        "Unmarked preview links:\n",
                        "- [Vercel](https://leaked-other.vercel.app)\n",
                        "- https://leaked-other.netlify.app\n",
                        "- https://leaked-other.pages.dev\n",
                        "- https://leaked-other.fly.dev\n",
                        "- https://leaked-other.onrender.com\n",
                        "- https://leaked-other.ngrok-free.app\n",
                        "- https://leaked-other.trycloudflare.com\n",
                        "Running at http://localhost:3000/app\n",
                        "Serving at http://127.0.0.1:8080/health\n",
                        "Deployed to https://my-app.vercel.app\n",
                        "Deployed at https://site-preview.netlify.app\n",
                        "Preview URL: https://demo.pages.dev\n",
                        "App URL: https://api.fly.dev\n",
                        "Live URL: https://svc.onrender.com\n",
                        "Serving on https://abc123.ngrok-free.app\n",
                        "Listening at https://tunnel.ngrok.io\n",
                        "Started server at https://quick-fox.trycloudflare.com\n",
                        "Deployed to https://staging.example.com (based on https://example.com/spec)\n",
                        "Preview URL: https://custom-preview.example.org/v2\n",
                    )
                    .into(),
                    state: wire::MessageState::Completed,
                },
            ),
            chat_item(
                "tool-bash-dev",
                2,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t1".into(),
                    name: "Bash".into(),
                    input_summary: "npm run dev".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some(concat!(
                        "  VITE v5.4.0  ready in 210 ms\n",
                        "  ➜  Local:   http://localhost:5173/\n",
                        "  ➜  Network: http://192.168.1.42:5173/\n",
                        "Ready in 210ms http://127.0.0.1:5174/\n",
                    )
                    .into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-shell-codex",
                3,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t1b".into(),
                    name: "shell".into(),
                    input_summary: "cargo run --bin server".into(),
                    status: wire::ToolStatus::Updated,
                    output_summary: Some("Listening on http://127.0.0.1:9000".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-mcp-deploy",
                4,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t1c".into(),
                    name: "mcp__vercel__deploy".into(),
                    input_summary: "{}".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Preview URL: https://mcp-deploy.vercel.app".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-read-ignored",
                5,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t2".into(),
                    name: "Read".into(),
                    input_summary: "README.md".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Local: http://localhost:4444\nPreview URL: https://readme.vercel.app".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-grep-ignored",
                6,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t3".into(),
                    name: "Grep".into(),
                    input_summary: "localhost".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Listening on http://localhost:4445".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-glob-ignored",
                7,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t4".into(),
                    name: "Glob".into(),
                    input_summary: "*.log".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Local: http://localhost:4446".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-ls-ignored",
                8,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t5".into(),
                    name: "LS".into(),
                    input_summary: ".".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Local: http://localhost:4447".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-mcp-get-ignored",
                9,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t6".into(),
                    name: "mcp__vercel__get_deployment_logs".into(),
                    input_summary: "dep_123".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some("Preview URL: https://other-deploy.vercel.app".into()),
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "tool-fetch",
                10,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "t7".into(),
                    name: "WebFetch".into(),
                    input_summary: "https://example.com/tutorial".into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: Some(
                        "Preview URL: https://sample.vercel.app and Local: http://localhost:9999"
                            .into(),
                    ),
                    truncated: false,
                    background: false,
                }),
            ),
        ];

        let results = collect_results(&items, &[], false);
        let urls: Vec<&str> = results
            .iter()
            .filter_map(|item| match item {
                ResultItem::Url { url, .. } => Some(url.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            urls,
            vec![
                "http://localhost:3000/app",
                "http://127.0.0.1:8080/health",
                "https://my-app.vercel.app",
                "https://site-preview.netlify.app",
                "https://demo.pages.dev",
                "https://api.fly.dev",
                "https://svc.onrender.com",
                "https://abc123.ngrok-free.app",
                "https://tunnel.ngrok.io",
                "https://quick-fox.trycloudflare.com",
                "https://staging.example.com",
                "https://custom-preview.example.org/v2",
                "http://localhost:5173/",
                "http://192.168.1.42:5173/",
                "http://127.0.0.1:5174/",
                "http://127.0.0.1:9000",
                "https://mcp-deploy.vercel.app",
            ]
        );
    }

    #[test]
    fn results_url_ignores_inspection_and_auditing_commands() {
        let audit_commands = [
            ("PowerShell", "Get-Process | Select-String 3000"),
            ("Bash", "netstat -ano | grep 3000"),
            ("shell", "lsof -i :3000"),
            ("PowerShell", "Get-Content server.log"),
            ("PowerShell", "Select-String -Path dev.log -Pattern Local"),
            ("Bash", "grep -rn Local: logs/"),
            ("run_command", "rg http://localhost logs/"),
            ("Bash", "cat .logs/vite.log"),
            ("Bash", "curl -s http://localhost:5173/"),
            ("Bash", "wget -qO- http://localhost:5173/"),
            ("command_execution", "npx lighthouse http://localhost:3000"),
            ("Bash", "ps aux | grep next"),
        ];

        let items: Vec<ChatItem> = audit_commands
            .iter()
            .enumerate()
            .map(|(idx, (tool_name, cmd))| {
                chat_item(
                    &format!("audit-{idx}"),
                    idx as u64 + 1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: format!("a-{idx}"),
                        name: (*tool_name).into(),
                        input_summary: (*cmd).into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: Some(
                            "Local: http://localhost:5173/\nPreview URL: https://leaked.vercel.app"
                                .into(),
                        ),
                        truncated: false,
                        background: false,
                    }),
                )
            })
            .collect();

        let results = collect_results(&items, &[], false);
        assert!(
            results.is_empty(),
            "inspection/auditing commands must never leak URLs into Results: {results:?}"
        );
    }

    #[test]
    fn results_url_remote_flag_is_true_only_for_local_urls_on_remote_hosts() {
        let items = vec![chat_item(
            "msg-1",
            1,
            ChatItemBody::AssistantMessage {
                text: "Local: http://localhost:3000\nPreview URL: https://my-app.vercel.app".into(),
                state: wire::MessageState::Completed,
            },
        )];

        // On This PC (local host), neither local nor public URLs are flagged as remote-host-only.
        let local_results = collect_results(&items, &[], false);
        assert_eq!(
            local_results,
            vec![
                ResultItem::Url {
                    url: "http://localhost:3000".into(),
                    remote: false,
                },
                ResultItem::Url {
                    url: "https://my-app.vercel.app".into(),
                    remote: false,
                },
            ]
        );

        // On a remote host, only loopback URLs are flagged `remote: true`.
        let remote_results = collect_results(&items, &[], true);
        assert_eq!(
            remote_results,
            vec![
                ResultItem::Url {
                    url: "http://localhost:3000".into(),
                    remote: true,
                },
                ResultItem::Url {
                    url: "https://my-app.vercel.app".into(),
                    remote: false,
                },
            ]
        );
    }

    #[test]
    fn workspace_deliverables_extract_office_csv_and_respect_exclusions_and_timestamps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("reports")).expect("create reports");
        fs::create_dir_all(root.join("exports")).expect("create exports");
        fs::create_dir_all(root.join(".git")).expect("create .git");
        fs::create_dir_all(root.join("node_modules/pkg")).expect("create node_modules");
        fs::create_dir_all(root.join("target/debug")).expect("create target");

        let session_created_at_ms = 1_750_000_000_000i64;
        let fresh_time =
            UNIX_EPOCH + std::time::Duration::from_millis((session_created_at_ms + 5_000) as u64);
        let stale_time =
            UNIX_EPOCH + std::time::Duration::from_millis((session_created_at_ms - 5_000) as u64);

        let write_with_time = |rel: &str, time: std::time::SystemTime| {
            let path = root.join(rel);
            let file = fs::File::create(&path).expect("create deliverable");
            file.set_modified(time).expect("set mtime");
        };

        write_with_time("reports/q4.xlsm", fresh_time);
        write_with_time("exports/metrics.csv", fresh_time);
        write_with_time("exports/events.parquet", fresh_time);
        write_with_time("reports/deck.key", fresh_time);
        write_with_time("reports/target.pdf", fresh_time);
        write_with_time("reports/stale.docx", stale_time);
        write_with_time(".git/notes.md", fresh_time);
        write_with_time("node_modules/pkg/readme.md", fresh_time);
        write_with_time("target/debug/report.html", fresh_time);

        let mut state = connected_state();
        let mut ws = workspace("w1", "p1", "main-wt", 1);
        ws.path = root.to_string_lossy().into_owned();
        state.workspaces = vec![ws];
        let session = agent("s-deliv", "w1", session_created_at_ms);
        state.agents = vec![session];

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 1,
            },
            items: vec![
                chat_item(
                    "tool-py",
                    1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "t1".into(),
                        name: "Bash".into(),
                        input_summary: "python export.py".into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: Some(
                            "Generated `reports/q4.xlsm` and exports/metrics.csv\n\
                             Ignored: .git/notes.md node_modules/pkg/readme.md target/debug/report.html\n\
                             Missing: reports/does_not_exist.pdf\n\
                             Stale: reports/stale.docx"
                                .into(),
                        ),
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "tool-incomplete",
                    2,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "t2".into(),
                        name: "Bash".into(),
                        input_summary: "python pending.py".into(),
                        status: wire::ToolStatus::Started,
                        output_summary: Some("reports/target.pdf".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "msg-summary",
                    3,
                    ChatItemBody::AssistantMessage {
                        text: "Created [Events](exports/events.parquet), \"reports/deck.key\", and reports/target.pdf.\n\
                               Remote doc https://example.com/remote.pdf is external."
                            .into(),
                        state: wire::MessageState::Completed,
                    },
                ),
            ],
            has_older: false,
            latest_turn: None,
            activity: None,
        })));

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-deliv"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });

        let files: Vec<&str> = summary
            .results
            .iter()
            .filter_map(|item| match item {
                ResultItem::File { path } => Some(path.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(
            files,
            vec![
                "reports/q4.xlsm",
                "exports/metrics.csv",
                "reports/deck.key",
                "exports/events.parquet",
                "reports/target.pdf",
            ]
        );
    }

    #[test]
    fn workspace_deliverables_cache_by_session_id_and_transcript_seq() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("reports")).expect("create reports");
        fs::write(root.join("reports/first.csv"), "a,b\n1,2\n").expect("write first.csv");
        fs::write(root.join("reports/second.xlsx"), "bin").expect("write second.xlsx");

        let mut state = connected_state();
        let mut ws = workspace("w1", "p1", "main-wt", 1);
        ws.path = root.to_string_lossy().into_owned();
        state.workspaces = vec![ws];
        state.agents = vec![agent("s-cache", "w1", 10)];

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 1,
            },
            items: vec![chat_item(
                "msg-1",
                1,
                ChatItemBody::AssistantMessage {
                    text: "Saved reports/first.csv".into(),
                    state: wire::MessageState::Completed,
                },
            )],
            has_older: false,
            latest_turn: None,
            activity: None,
        })));

        let first = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-cache"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });
        assert_eq!(
            first.results,
            vec![ResultItem::File {
                path: "reports/first.csv".into(),
            }]
        );

        // Delete the file on disk while keeping (session_id, transcript_seq) unchanged:
        // cache hit must serve the cached entry without re-scanning disk.
        fs::remove_file(root.join("reports/first.csv")).expect("remove first.csv");
        let cached = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-cache"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });
        assert_eq!(
            cached.results,
            vec![ResultItem::File {
                path: "reports/first.csv".into(),
            }]
        );

        // Advance transcript_seq: cache misses and reflects current disk state.
        transcript.apply(ChatEvent::Batch(wire::ChatBatch {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 2,
            },
            updates: vec![wire::ChatUpdate::Item {
                item: chat_item(
                    "msg-2",
                    2,
                    ChatItemBody::AssistantMessage {
                        text: "Saved reports/second.xlsx".into(),
                        state: wire::MessageState::Completed,
                    },
                ),
            }],
            activity: None,
        }));
        let refreshed = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-cache"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });
        assert_eq!(
            refreshed.results,
            vec![ResultItem::File {
                path: "reports/second.xlsx".into(),
            }]
        );
    }

    #[test]
    fn resolve_workspace_file_url_enforces_containment_and_strips_windows_verbatim_prefix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join("reports")).expect("create reports");
        fs::create_dir_all(root.join(".git")).expect("create .git");
        fs::write(root.join("reports/q4.xlsx"), "sheet").expect("write q4.xlsx");
        fs::write(root.join(".git/config"), "git").expect("write .git/config");
        fs::write(outside.path().join("secret.csv"), "secret").expect("write secret.csv");

        let url = resolve_workspace_file_url(root, "./reports\\q4.xlsx")
            .expect("valid workspace file resolves");
        assert!(url.starts_with("file://"));
        assert!(
            !url.contains("//?/"),
            "Windows verbatim prefix must be stripped: {url}"
        );
        assert!(url.ends_with("reports/q4.xlsx"), "{url}");

        assert_eq!(resolve_workspace_file_url(root, "../secret.csv"), None);
        assert_eq!(resolve_workspace_file_url(root, ".git/config"), None);
        assert_eq!(resolve_workspace_file_url(root, "reports"), None);
        assert_eq!(
            resolve_workspace_file_url(root, "reports/missing.csv"),
            None
        );
        assert_eq!(
            resolve_workspace_file_url(root, &outside.path().join("secret.csv").to_string_lossy()),
            None
        );

        #[cfg(windows)]
        {
            let link_path = root.join("reports/escape.csv");
            if std::os::windows::fs::symlink_file(outside.path().join("secret.csv"), &link_path)
                .is_ok()
            {
                assert_eq!(resolve_workspace_file_url(root, "reports/escape.csv"), None);
            }
        }
        #[cfg(unix)]
        {
            let link_path = root.join("reports/escape.csv");
            std::os::unix::fs::symlink(outside.path().join("secret.csv"), &link_path)
                .expect("create symlink");
            assert_eq!(resolve_workspace_file_url(root, "reports/escape.csv"), None);
        }
    }

    #[test]
    fn background_tasks_card_collects_flagged_and_legacy_tasks_with_live_vs_ended_states() {
        use massorca_ui::components::session_summary_card::CardKind;

        let mut state = StoreState::default();
        let mut live_session = agent("s-bg", "w1", 10);
        live_session.execution.state = TerminalState::Live;
        state.agents.push(live_session);

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(wire::ChatSnapshot {
            cursor: wire::ChatCursor {
                epoch: "e1".into(),
                seq: 5,
            },
            has_older: false,
            latest_turn: None,
            items: vec![
                chat_item(
                    "fg-tool",
                    1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "fg-1".into(),
                        name: "Bash".into(),
                        input_summary: "git status".into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: Some("clean".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "bg-running",
                    2,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "bg-1".into(),
                        name: "Bash".into(),
                        input_summary: "npm run dev".into(),
                        status: wire::ToolStatus::Updated,
                        output_summary: Some("Listening on 5173".into()),
                        truncated: false,
                        background: true,
                    }),
                ),
                chat_item(
                    "bg-legacy-json",
                    3,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "bg-2".into(),
                        name: "Monitor".into(),
                        input_summary:
                            r#"{"description": "Watch API logs", "run_in_background": true}"#.into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: Some("All clear".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "bg-failed",
                    4,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "bg-3".into(),
                        name: "PowerShell".into(),
                        input_summary: "cargo watch".into(),
                        status: wire::ToolStatus::Failed,
                        output_summary: Some("Command running in background failed".into()),
                        truncated: false,
                        background: false,
                    }),
                ),
            ],
            activity: None,
        })));

        let live_summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-bg"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });

        assert!(live_summary.has(CardKind::BackgroundTasks));
        assert_eq!(
            live_summary.value(CardKind::BackgroundTasks).as_deref(),
            Some("1 running")
        );
        assert_eq!(
            live_summary.background,
            vec![
                BackgroundTask {
                    name: "npm run dev".into(),
                    state: UiAgentState::Running,
                    duration: None,
                },
                BackgroundTask {
                    name: "Watch API logs".into(),
                    state: UiAgentState::Done,
                    duration: None,
                },
                BackgroundTask {
                    name: "cargo watch".into(),
                    state: UiAgentState::Error,
                    duration: None,
                },
            ]
        );

        // Once the session ends, previously running background tasks appear Idle instead of spinning.
        state.agents[0].execution.state = TerminalState::Exited;
        let ended_summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-bg"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });
        assert_eq!(ended_summary.background[0].state, UiAgentState::Idle);
        assert_eq!(
            ended_summary.value(CardKind::BackgroundTasks).as_deref(),
            Some("0 running")
        );
    }

    #[test]
    fn background_tasks_preserve_full_untruncated_and_multiline_commands() {
        let mut state = connected_state();
        let mut session = agent("s-long-bg", "w1", 10);
        session.execution.state = TerminalState::Live;
        state.agents.push(session);

        let long_command = "sleep 60 && echo \"background wait finished after checking all PDF, HTML, and configuration files in the workspace\"";
        let multiline_command = "for i in 1 2 3 4 5 6; do\n  massorca swarm read\ndone";
        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e-long".into(),
                seq: 2,
            },
            has_older: false,
            latest_turn: None,
            items: vec![
                chat_item(
                    "bg-long",
                    1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "bg-long".into(),
                        name: "Bash".into(),
                        input_summary: long_command.into(),
                        status: wire::ToolStatus::Updated,
                        output_summary: Some("Running in background".into()),
                        truncated: false,
                        background: true,
                    }),
                ),
                chat_item(
                    "bg-multi",
                    2,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "bg-multi".into(),
                        name: "Bash".into(),
                        input_summary: serde_json::json!({
                            "description": "Poll swarm",
                            "command": multiline_command,
                            "run_in_background": true
                        })
                        .to_string(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: true,
                    }),
                ),
            ],
            activity: None,
        })));

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-long-bg"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });

        assert_eq!(summary.background.len(), 2);
        assert_eq!(summary.background[0].name.as_ref(), long_command);
        assert_eq!(summary.background[1].name.as_ref(), multiline_command);
    }

    #[test]
    fn antigravity_async_wait_and_duration_background_task_appears_in_session_summary() {
        let mut state = connected_state();
        let mut session = agent("s-agy-bg", "w1", 10);
        session.kind = "antigravity".into();
        session.execution.state = TerminalState::Live;
        state.agents.push(session);

        // Exact shape recorded by Antigravity ACP for a 30s backgrounded run_command (task-53).
        let input_json = serde_json::json!({
            "CommandLine": "$start = Get-Date; Start-Sleep -Seconds 30; Write-Output 'done'",
            "IsDaemon": false,
            "NotificationTimeoutSeconds": 45,
            "WaitMsBeforeAsync": 500,
            "toolSummary": "Background 30-second wait task"
        })
        .to_string();
        let output_json = serde_json::json!({
            "output": "Duration: 30s\nCommand exited with code 0.\n\nCommand output:\nBackground task completed\n",
            "exit_code": 0
        })
        .to_string();

        // A normal synchronous command (WaitMsBeforeAsync: 5000, no Duration line) must NOT appear.
        let fg_input_json = serde_json::json!({
            "CommandLine": "git status",
            "WaitMsBeforeAsync": 5000,
            "toolSummary": "Git status check"
        })
        .to_string();
        let fg_output_json = serde_json::json!({
            "output": "Command exited with code 0.\n\nCommand output:\nOn branch main\n",
            "exit_code": 0
        })
        .to_string();

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e-agy".into(),
                seq: 2,
            },
            has_older: false,
            latest_turn: None,
            items: vec![
                chat_item(
                    "fg-1",
                    1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "fg-1".into(),
                        name: "git status".into(),
                        input_summary: fg_input_json,
                        status: wire::ToolStatus::Completed,
                        output_summary: Some(fg_output_json),
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "task-53",
                    2,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "call_11573320281335627535".into(),
                        name: "$start = Get-Date; Start-Sleep -Seconds 30".into(),
                        input_summary: input_json,
                        status: wire::ToolStatus::Completed,
                        output_summary: Some(output_json),
                        truncated: false,
                        background: false,
                    }),
                ),
            ],
            activity: None,
        })));

        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s-agy-bg"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });

        assert!(summary.has(CardKind::BackgroundTasks));
        assert_eq!(
            summary.background,
            vec![BackgroundTask {
                name: "Background 30-second wait task".into(),
                state: UiAgentState::Done,
                duration: Some("30s".into()),
            }]
        );
    }

    #[gpui::test]
    fn stop_background_task_action_interrupts_active_chat_session(cx: &mut TestAppContext) {
        use crate::service::{ChatCommand, Command};

        let (mut rig, cx) = super::super::service_tests::rig(cx, &[("p1", "alpha")]);
        let mut session = agent("s-bg-chat", "w1", 10);
        session.run = wire::RunType::Chat;
        session.execution.state = TerminalState::Live;
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![session]))
            .expect("agents");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s-bg-chat", cx);
        });
        cx.run_until_parked();

        // Drain any Watch commands queued by open_session.
        while rig.script.next().is_some() {}

        rig.shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(SummaryAction::StopBackgroundTask(0), cx);
        });
        cx.run_until_parked();

        let mut interrupted_session = None;
        while let Some(command) = rig.script.next() {
            if let Command::Chat(ChatCommand::Interrupt { session, reply }) = command {
                interrupted_session = Some(session);
                let _ = reply.send(Ok(crate::service::fixtures::base_chat_interrupted()));
            }
        }
        assert_eq!(
            interrupted_session.as_deref(),
            Some("s-bg-chat"),
            "StopBackgroundTask must dispatch agent.chat.interrupt for active chat session"
        );
    }

    fn sample_extension(id: &str, name: &str, state: ExtensionState) -> ExtensionItem {
        use massorca_protocol::methods::extensions::{Listing, Risk, RiskLevel, UninstallEffects};

        ExtensionItem {
            id: id.to_owned(),
            name: name.to_owned(),
            description: "desc".to_owned(),
            version: "1.0.0".to_owned(),
            publisher: "acme".to_owned(),
            state,
            installed: None,
            listing: Listing {
                logo: None,
                category: "extensions".to_owned(),
                developer: None,
                mention: None,
                banner: None,
                connections: Vec::new(),
                website: None,
                privacy: None,
                terms: None,
            },
            permissions: Vec::new(),
            risk: Risk {
                level: RiskLevel::Low,
                reasons: Vec::new(),
            },
            readme: None,
            agents: Vec::new(),
            programs: Vec::new(),
            detected: None,
            settings: Vec::new(),
            uninstall: UninstallEffects {
                package_files: true,
                storage: false,
                settings: Vec::new(),
                secret_names: Vec::new(),
                secrets_unscoped: false,
                connections: Vec::new(),
                cli_binaries: Vec::new(),
                offered_agent_homes: Vec::new(),
            },
            problem: None,
        }
    }

    fn sample_extensions_read(
        installed: Vec<ExtensionItem>,
        owners: Vec<massorca_protocol::methods::extension_points::ExtensionPointOwner>,
    ) -> crate::service::ExtensionsRead {
        use crate::service::{ExtensionHistory, ExtensionsRead};
        use massorca_protocol::methods::extension_points::ExtensionPointsList;

        ExtensionsRead {
            number: 1,
            installed: Ok(installed),
            catalogue: Ok(Vec::new()),
            history: ExtensionHistory {
                points: ExtensionPointsList {
                    owners,
                    problems: Vec::new(),
                },
                ..ExtensionHistory::default()
            },
        }
    }

    fn component_override(
        project_id: &str,
        kind: ProjectComponentKind,
        component_id: &str,
        enabled: bool,
    ) -> ProjectComponentOverride {
        ProjectComponentOverride {
            project_id: project_id.to_owned(),
            kind,
            component_id: component_id.to_owned(),
            enabled,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn collect_local_connectors_respects_extension_state_plugin_and_mcp_overrides() {
        use massorca_protocol::methods::extension_points::ExtensionPointOwner;
        use massorca_protocol::methods::extensions::ExtensionSettingValue;

        let mut state = connected_state();
        state.extensions = Some(sample_extensions_read(
            vec![
                sample_extension("acme.engram", "Engram", ExtensionState::Enabled),
                sample_extension("acme.disabled", "DisabledPkg", ExtensionState::Disabled),
                sample_extension("acme.suite", "Suite", ExtensionState::Enabled),
            ],
            vec![
                ExtensionPointOwner {
                    owner: "ext:acme.engram".to_owned(),
                    mcp_servers: vec!["acme.engram/engram".to_owned()],
                    ..ExtensionPointOwner::default()
                },
                ExtensionPointOwner {
                    owner: "ext:acme.disabled".to_owned(),
                    mcp_servers: vec!["acme.disabled/notes".to_owned()],
                    ..ExtensionPointOwner::default()
                },
                ExtensionPointOwner {
                    owner: "ext:acme.suite".to_owned(),
                    mcp_servers: vec![
                        "acme.suite/github".to_owned(),
                        "acme.suite/linear".to_owned(),
                        "acme.suite/jira".to_owned(),
                    ],
                    ..ExtensionPointOwner::default()
                },
            ],
        ));

        // Baseline: Engram + Suite servers are enabled; DisabledPkg is excluded.
        let ws = state.workspace("w1").cloned();
        let baseline = collect_local_connectors(&state, ws.as_ref(), &[]);
        let baseline_names: Vec<&str> = baseline.iter().map(|c| c.name.as_ref()).collect();
        assert_eq!(baseline_names, vec!["Engram", "github", "linear", "jira"]);

        // Disable `linear` by full key, `jira` by short_id, and check full-key precedence over short_id for `github`.
        state.project_component_overrides.insert(
            "p1".to_owned(),
            vec![
                component_override("p1", ProjectComponentKind::Mcp, "acme.suite/linear", false),
                component_override("p1", ProjectComponentKind::Mcp, "jira", false),
                component_override("p1", ProjectComponentKind::Mcp, "acme.suite/github", true),
                component_override("p1", ProjectComponentKind::Mcp, "github", false),
            ],
        );
        let with_mcp_overrides = collect_local_connectors(&state, ws.as_ref(), &[]);
        let mcp_names: Vec<&str> = with_mcp_overrides.iter().map(|c| c.name.as_ref()).collect();
        assert_eq!(mcp_names, vec!["Engram", "github"]);

        // Parent Plugin override `false` overrides even an explicit `Mcp` `true` override.
        state.project_component_overrides.insert(
            "p1".to_owned(),
            vec![
                component_override("p1", ProjectComponentKind::Plugin, "acme.suite", false),
                component_override("p1", ProjectComponentKind::Mcp, "acme.suite/github", true),
            ],
        );
        let with_plugin_off = collect_local_connectors(&state, ws.as_ref(), &[]);
        let plugin_off_names: Vec<&str> = with_plugin_off.iter().map(|c| c.name.as_ref()).collect();
        assert_eq!(plugin_off_names, vec!["Engram"]);

        // Package setting `mcp_enabled = false` disables extension MCP when no project override is set.
        state.project_component_overrides.clear();
        state.package_settings.insert(
            "acme.engram".to_owned(),
            ExtensionSettings {
                id: "acme.engram".to_owned(),
                settings: vec![ExtensionSettingValue {
                    key: "mcp_enabled".to_owned(),
                    title: "MCP".to_owned(),
                    value_type: "boolean".to_owned(),
                    section: "basic".to_owned(),
                    value: serde_json::Value::Bool(false),
                    default: serde_json::Value::Bool(true),
                    is_default: false,
                    choices: None,
                    help: None,
                    placeholder: None,
                }],
            },
        );
        let with_pkg_setting_off = collect_local_connectors(&state, ws.as_ref(), &[]);
        let pkg_off_names: Vec<&str> = with_pkg_setting_off
            .iter()
            .map(|c| c.name.as_ref())
            .collect();
        assert_eq!(pkg_off_names, vec!["github", "linear", "jira"]);
    }

    #[test]
    fn collect_local_connectors_merges_bounded_mcp_json_and_observed_tool_calls() {
        use massorca_protocol::methods::extension_points::ExtensionPointOwner;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(
            root.join(".mcp.json"),
            r#"{
                "mcpServers": {
                    "engram": { "command": "engram", "args": ["mcp"] },
                    "openmetadata": { "command": "npx", "args": ["-y", "openmetadata-mcp"] },
                    "disabled-srv": { "command": "foo", "disabled": true }
                }
            }"#,
        )
        .expect("write .mcp.json");

        let mut state = connected_state();
        let mut ws = workspace("w1", "p1", "main-wt", 1);
        ws.path = root.to_string_lossy().into_owned();
        state.workspaces = vec![ws.clone()];
        state.agents = vec![agent("s1", "w1", 10)];
        state.extensions = Some(sample_extensions_read(
            vec![sample_extension(
                "acme.engram",
                "Engram",
                ExtensionState::Enabled,
            )],
            vec![ExtensionPointOwner {
                owner: "ext:acme.engram".to_owned(),
                mcp_servers: vec!["acme.engram/engram".to_owned()],
                ..ExtensionPointOwner::default()
            }],
        ));

        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 3,
            },
            items: vec![
                chat_item(
                    "mcp-1",
                    1,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "m1".into(),
                        name: "mcp__openmetadata__search_entities".into(),
                        input_summary: "{}".into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "mcp-2",
                    2,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "m2".into(),
                        name: "mcp__linear__list_issues".into(),
                        input_summary: "{}".into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
                ),
                chat_item(
                    "mcp-bad",
                    3,
                    ChatItemBody::ToolUse(wire::ToolUse {
                        tool_use_id: "m3".into(),
                        name: "mcp__malformed".into(),
                        input_summary: "{}".into(),
                        status: wire::ToolStatus::Completed,
                        output_summary: None,
                        truncated: false,
                        background: false,
                    }),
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
            captured_prototypes: &[],
            now: Instant::now(),
        });

        assert!(summary.has(CardKind::Connectors));
        assert_eq!(
            summary.value(CardKind::Connectors).as_deref(),
            Some("3 connected")
        );
        assert_eq!(
            summary.connectors,
            vec![
                Connector {
                    name: "Engram".into(),
                    connected: true,
                    reason: None,
                },
                Connector {
                    name: "openmetadata".into(),
                    connected: true,
                    reason: None,
                },
                Connector {
                    name: "linear".into(),
                    connected: true,
                    reason: None,
                },
            ]
        );

        // An oversized (>= 64 KiB) .mcp.json must be ignored by the bounded read.
        let big_pad = "a".repeat(64 * 1024);
        fs::write(
            root.join(".mcp.json"),
            format!(r#"{{"mcpServers":{{"huge":{{"command":"{big_pad}"}}}}}}"#),
        )
        .expect("write oversized .mcp.json");
        assert!(read_workspace_mcp_servers(root).is_empty());
    }

    #[gpui::test]
    fn connectors_card_renders_and_toggles_in_session_summary_region(cx: &mut TestAppContext) {
        use massorca_protocol::methods::extension_points::ExtensionPointOwner;

        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(
            dir.path().join(".mcp.json"),
            r#"{"mcpServers":{"openmetadata":{"command":"npx"}}}"#,
        )
        .expect("write .mcp.json");

        let (rig, cx) = super::super::app_theme_tests::rig(cx);
        rig.shell.update(cx, |shell, cx| {
            shell
                .model
                .restore_open_regions(vec![Region::SessionSummary]);
            cx.notify();
        });

        let mut ws = workspace("w1", "p1", "main", 1);
        ws.path = dir.path().to_string_lossy().into_owned();
        let session = agent("s1", "w1", 10);

        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "massorca")],
                workspaces: vec![ws],
            })
            .unwrap();
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![session]))
            .unwrap();
        rig.updates
            .send(StoreUpdate::Extensions(sample_extensions_read(
                vec![sample_extension(
                    "acme.engram",
                    "Engram",
                    ExtensionState::Enabled,
                )],
                vec![ExtensionPointOwner {
                    owner: "ext:acme.engram".to_owned(),
                    mcp_servers: vec!["acme.engram/engram".to_owned()],
                    ..ExtensionPointOwner::default()
                }],
            )))
            .unwrap();
        rig.updates
            .send(StoreUpdate::Chat {
                session: "s1".to_owned(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    cursor: ChatCursor {
                        epoch: "e1".into(),
                        seq: 1,
                    },
                    items: vec![chat_item(
                        "mcp-1",
                        1,
                        ChatItemBody::ToolUse(wire::ToolUse {
                            tool_use_id: "m1".into(),
                            name: "mcp__github__list_prs".into(),
                            input_summary: "{}".into(),
                            status: wire::ToolStatus::Completed,
                            output_summary: None,
                            truncated: false,
                            background: false,
                        }),
                    )],
                    has_older: false,
                    latest_turn: None,
                    activity: None,
                })),
            })
            .unwrap();
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s1", cx);
            cx.notify();
        });
        super::super::app_theme_tests::draw(cx);

        rig.shell.read_with(cx, |shell, cx| {
            let state = shell.store.read(cx).state();
            let transcript = shell
                .chat_transcripts
                .get("s1")
                .or_else(|| state.chat.get("s1"));
            let summary = build_session_summary(SummarySource {
                state,
                local_session_id: Some("s1"),
                remote_session: None,
                transcript,
                captured_prototypes: &[],
                now: Instant::now(),
            });
            assert!(summary.visible().contains(&CardKind::Connectors));
            assert_eq!(
                summary.value(CardKind::Connectors).as_deref(),
                Some("3 connected")
            );
            let names: Vec<&str> = summary.connectors.iter().map(|c| c.name.as_ref()).collect();
            assert_eq!(names, vec!["Engram", "openmetadata", "github"]);
        });

        rig.shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(SummaryAction::Toggle(CardKind::Connectors), cx);
        });
        super::super::app_theme_tests::draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                shell
                    .session_summary_expanded
                    .contains(&CardKind::Connectors)
            );
        });
        assert!(cx.debug_bounds("session-summary-body").is_some());
    }

    #[test]
    fn resolve_session_checklist_unifies_swarm_tasks_fenced_blocks_and_tool_updates() {
        use massorca_protocol::methods::workspace_swarm::{
            WorkspaceSwarmMission, WorkspaceSwarmMissionStatus, WorkspaceSwarmSnapshot,
            WorkspaceSwarmTask, WorkspaceSwarmTaskStatus,
        };

        // 1. TodoWrite and update_plan normalization, ignoring failed calls and nested doc fences.
        let items = vec![
            chat_item(
                "doc-only",
                1,
                ChatItemBody::AssistantMessage {
                    text: "````markdown\n```massorca-checklist\n- [ ] Ignore doc example\n```\n````"
                        .into(),
                    state: wire::MessageState::Completed,
                },
            ),
            chat_item(
                "todo-1",
                2,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "tu-1".into(),
                    name: "TodoWrite".into(),
                    input_summary: r#"{"todos":[{"content":"Audit","status":"completed"},{"content":"Patch","status":"in_progress","activeForm":"Patching"}]}"#.into(),
                    status: wire::ToolStatus::Completed,
                    output_summary: None,
                    truncated: false,
                    background: false,
                }),
            ),
            chat_item(
                "plan-failed",
                3,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: "tu-2".into(),
                    name: "update_plan".into(),
                    input_summary: r#"{"plan":[{"step":"Bad","status":"pending"}]}"#.into(),
                    status: wire::ToolStatus::Failed,
                    output_summary: None,
                    truncated: false,
                    background: false,
                }),
            ),
        ];
        let resolved = resolve_session_checklist(None, &items).expect("todowrite checklist");
        assert_eq!(resolved.tasks.len(), 2);
        assert_eq!(resolved.tasks[0].status, TaskStatus::Completed);
        assert_eq!(resolved.tasks[1].status, TaskStatus::InProgress);
        assert_eq!(resolved.tasks[1].label(), "Patching");

        // update_plan with explanation + inProgress camelCase overrides earlier TodoWrite.
        let mut with_update_plan = items.clone();
        with_update_plan.push(chat_item(
            "up-1",
            4,
            ChatItemBody::ToolUse(wire::ToolUse {
                tool_use_id: "tu-3".into(),
                name: "update_plan".into(),
                input_summary: r#"{"explanation":"Switched strategy","plan":[{"step":"Verify","status":"inProgress"}]}"#.into(),
                status: wire::ToolStatus::Completed,
                output_summary: None,
                truncated: false,
                background: false,
            }),
        ));
        let updated = resolve_session_checklist(None, &with_update_plan).expect("update_plan");
        assert_eq!(updated.explanation.as_deref(), Some("Switched strategy"));
        assert_eq!(updated.tasks.len(), 1);
        assert_eq!(updated.tasks[0].content, "Verify");
        assert_eq!(updated.tasks[0].status, TaskStatus::InProgress);

        // Explicit empty TodoWrite clears previous checklist instead of leaking stale items.
        let mut cleared = with_update_plan;
        cleared.push(chat_item(
            "todo-clear",
            5,
            ChatItemBody::ToolUse(wire::ToolUse {
                tool_use_id: "tu-4".into(),
                name: "TodoWrite".into(),
                input_summary: r#"{"todos":[]}"#.into(),
                status: wire::ToolStatus::Completed,
                output_summary: None,
                truncated: false,
                background: false,
            }),
        ));
        assert!(resolve_session_checklist(None, &cleared).is_none());

        // 2. Active Swarm snapshot structured tasks (0251) sort by ordinal and skip Cancelled,
        // taking precedence over earlier chat checklists while active.
        let mut active_swarm = WorkspaceSwarmSnapshot {
            mission: WorkspaceSwarmMission {
                id: "m1".into(),
                workspace_id: "w1".into(),
                coordinator_session_id: "s1".into(),
                title: "Wave 2".into(),
                goal: "Ship".into(),
                status: WorkspaceSwarmMissionStatus::Active,
                created_at_ms: 1,
                updated_at_ms: 2,
                closed_at_ms: None,
            },
            members: Vec::new(),
            messages: Vec::new(),
            head_seq: 0,
            threads: Vec::new(),
            tasks: vec![
                WorkspaceSwarmTask {
                    id: "t2".into(),
                    mission_id: "m1".into(),
                    thread_id: None,
                    member_name: None,
                    title: "Second".into(),
                    status: WorkspaceSwarmTaskStatus::Running,
                    ordinal: 2,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                },
                WorkspaceSwarmTask {
                    id: "t1".into(),
                    mission_id: "m1".into(),
                    thread_id: None,
                    member_name: None,
                    title: "First".into(),
                    status: WorkspaceSwarmTaskStatus::Done,
                    ordinal: 1,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                },
                WorkspaceSwarmTask {
                    id: "t3".into(),
                    mission_id: "m1".into(),
                    thread_id: None,
                    member_name: None,
                    title: "Cancelled".into(),
                    status: WorkspaceSwarmTaskStatus::Cancelled,
                    ordinal: 3,
                    created_at_ms: 1,
                    updated_at_ms: 2,
                },
            ],
        };
        // The session's own list wins over an active mission's tasks: the Swarm tab already shows those.
        let own =
            resolve_session_checklist(Some(&active_swarm), &items).expect("the session's list");
        assert_eq!(own.tasks[0].content, "Audit");
        // The mission's tasks stand in only while the session has no list of its own.
        let from_swarm =
            resolve_session_checklist(Some(&active_swarm), &[]).expect("active swarm tasks");
        assert_eq!(from_swarm.tasks.len(), 2);
        assert_eq!(from_swarm.tasks[0].content, "First");
        assert_eq!(from_swarm.tasks[0].status, TaskStatus::Completed);
        assert_eq!(from_swarm.tasks[1].content, "Second");
        assert_eq!(from_swarm.tasks[1].status, TaskStatus::InProgress);

        // 3. When swarm mission is completed and the coordinator emits a final massorca-checklist
        // with unchecked external steps, Session Summary Checklist mirrors that final checklist.
        active_swarm.mission.status = WorkspaceSwarmMissionStatus::Completed;
        let mut state = connected_state();
        state.agents = vec![agent("s1", "w1", 10)];
        state.workspace_swarms.insert("s1".into(), active_swarm);
        let mut transcript = ChatTranscript::default();
        transcript.apply(ChatEvent::Snapshot(Box::new(ChatSnapshot {
            cursor: ChatCursor {
                epoch: "e1".into(),
                seq: 1,
            },
            items: vec![chat_item(
                "final-chk",
                1,
                ChatItemBody::AssistantMessage {
                    text: "Summary\n```massorca-checklist\n- [x] Close swarm\n- [ ] Staging approval\n```"
                        .into(),
                    state: wire::MessageState::Completed,
                },
            )],
            has_older: false,
            latest_turn: None,
            activity: None,
        })));
        let summary = build_session_summary(SummarySource {
            state: &state,
            local_session_id: Some("s1"),
            remote_session: None,
            transcript: Some(&transcript),
            captured_prototypes: &[],
            now: Instant::now(),
        });
        assert_eq!(summary.checklist.len(), 2);
        assert_eq!(summary.checklist[0].text.as_ref(), "Close swarm");
        assert!(summary.checklist[0].done);
        assert_eq!(summary.checklist[1].text.as_ref(), "Staging approval");
        assert!(!summary.checklist[1].done);
    }

    #[test]
    fn collect_background_tasks_places_running_tasks_first_preserving_relative_order() {
        let mut session = agent("s1", "w1", 10);
        session.execution.state = TerminalState::Live;

        let make_bg = |id: &str, pos: u64, cmd: &str, status: wire::ToolStatus| {
            chat_item(
                id,
                pos,
                ChatItemBody::ToolUse(wire::ToolUse {
                    tool_use_id: id.into(),
                    name: "Bash".into(),
                    input_summary: cmd.into(),
                    output_summary: None,
                    status,
                    truncated: false,
                    background: true,
                }),
            )
        };

        let items = vec![
            make_bg("t1", 1, "first-done", wire::ToolStatus::Completed),
            make_bg("t2", 2, "second-failed", wire::ToolStatus::Failed),
            make_bg("t3", 3, "third-running", wire::ToolStatus::Started),
            make_bg("t4", 4, "fourth-done", wire::ToolStatus::Completed),
            make_bg("t5", 5, "fifth-running", wire::ToolStatus::Updated),
        ];

        let tasks = collect_background_tasks(&session, &items);
        let summary: Vec<(&str, UiAgentState)> =
            tasks.iter().map(|t| (t.name.as_ref(), t.state)).collect();
        assert_eq!(
            summary,
            vec![
                ("third-running", UiAgentState::Running),
                ("fifth-running", UiAgentState::Running),
                ("first-done", UiAgentState::Done),
                ("second-failed", UiAgentState::Error),
                ("fourth-done", UiAgentState::Done),
            ]
        );
    }

    #[gpui::test]
    fn summary_open_file_action_opens_work_panel_editor_tab_instead_of_external_url(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::service::{Command, FileCommand, StoreUpdate};

        let (mut rig, cx) = super::super::service_tests::rig(cx, &[]);
        let ws_dir = tempfile::tempdir().expect("workspace tempdir");
        std::fs::create_dir_all(ws_dir.path().join("reports")).expect("create reports dir");
        std::fs::write(ws_dir.path().join("reports/q4.csv"), "a,b\n1,2\n").expect("write csv");

        let mut ws = workspace("w1", "p1", "main", 1);
        ws.path = ws_dir.path().to_string_lossy().into_owned();
        let session = agent("s1", "w1", 10);

        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![project("p1", "massorca")],
                workspaces: vec![ws],
            })
            .unwrap();
        rig.updates
            .send(StoreUpdate::AgentsResync(vec![session]))
            .unwrap();
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.open_session("s1", cx);
            cx.notify();
        });
        cx.run_until_parked();
        while rig.script.next().is_some() {}

        rig.shell.update(cx, |shell, cx| {
            shell.handle_session_summary_action(
                SummaryAction::OpenFile("reports/q4.csv".into()),
                cx,
            );
        });
        cx.run_until_parked();

        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some("reports/q4.csv".to_owned()),
            "existing clipboard copy expectation must stay intact"
        );
        assert_eq!(
            cx.opened_url(),
            None,
            "Results file click must not open an external OS URL"
        );

        let mut read_path = None;
        while let Some(cmd) = rig.script.next() {
            if let Command::Files(FileCommand::Read { params, .. }) = cmd {
                assert_eq!(params.workspace, "w1");
                assert_eq!(params.project, None);
                read_path = Some(params.path);
            }
        }
        assert_eq!(read_path.as_deref(), Some("reports/q4.csv"));
        rig.shell.read_with(cx, |shell, _| {
            let tabs = shell.editor_tabs_for_workspace("w1");
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].rel_path, "reports/q4.csv");
        });
    }
}
