//! View model and pure rules for the Tasks page (SCM-22, STAT-15, PLAT-30, D-WS-24).
//!
//! All functions here are free of GPUI types so they can be tested as plain Rust.

use std::collections::{BTreeMap, BTreeSet};

use massorca_protocol::methods::agents::{ActivityState, AgentKind, AgentSession, Outcome};
use massorca_protocol::methods::hosted_review::{
    HostedReviewProgram, HostedReviewProviderStatusList, HostedReviewSignedIn,
};
use massorca_protocol::methods::hosted_services::{ServiceList, ServiceState};
use massorca_protocol::methods::orchestration::{RunDetails, RunTask, RunTaskStatus};
use massorca_protocol::methods::projects::Project;
use massorca_protocol::methods::tasks::{CardState, Column as TaskColumn, Task};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::Workspace;

use crate::model::agent_sessions::agent_of_kind;
use crate::model::chat_transcript::ChatTranscript;
use crate::model::shell::{Agent, AgentState, HostReach, ShellSnapshot};
use crate::model::teams::{Column as TeamColumn, TeamsState};
use crate::service::{StoreState, TeamRecord};
use massorca_protocol::methods::chat::{Approval, ApprovalState, ChatItemBody};
use massorca_protocol::methods::git::remotes::Provider;

/// Which mode the Tasks page composer targets (agreement A31, D-WS-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TasksCreateMode {
    #[default]
    Workspaces,
    BotTeams,
}

impl TasksCreateMode {
    pub const ALL: [Self; 2] = [Self::Workspaces, Self::BotTeams];

    pub const fn index(self) -> usize {
        match self {
            Self::Workspaces => 0,
            Self::BotTeams => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::BotTeams,
            _ => Self::Workspaces,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Workspaces => "Workspaces",
            Self::BotTeams => "Bot Teams",
        }
    }
}

/// Whether a newly created Bot Teams task starts immediately or waits in "To do" (D-WS-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotStartTiming {
    #[default]
    StartNow,
    Later,
}

impl BotStartTiming {
    pub const ALL: [Self; 2] = [Self::StartNow, Self::Later];

    pub const fn index(self) -> usize {
        match self {
            Self::StartNow => 0,
            Self::Later => 1,
        }
    }

    pub const fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Later,
            _ => Self::StartNow,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::StartNow => "Start now",
            Self::Later => "Later",
        }
    }
}

/// Which source filter is active in the "Open tasks" section (SCM-22, D-WS-24).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskSourceFilter {
    #[default]
    All,
    BotTeams,
    Orchestration,
    GitHub,
    Linear,
    Jira,
}

impl TaskSourceFilter {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::BotTeams,
        Self::Orchestration,
        Self::GitHub,
        Self::Linear,
        Self::Jira,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All sources",
            Self::BotTeams => "Bot Teams",
            Self::Orchestration => "Runs",
            Self::GitHub => "GitHub",
            Self::Linear => "Linear",
            Self::Jira => "Jira",
        }
    }

    pub const fn is_external_provider(self) -> bool {
        matches!(self, Self::GitHub | Self::Linear | Self::Jira)
    }
}

/// Connection state of an external issue/review provider shown in the source picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderConnection {
    Connected { detail: String },
    NotConnected { reason: String },
    Unknown,
}

/// Connection summary for external task sources (SCM-22).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceStatuses {
    pub github: Option<ProviderConnection>,
    pub linear: Option<ProviderConnection>,
    pub jira: Option<ProviderConnection>,
}

impl SourceStatuses {
    /// Builds source connection statuses from `hosted_review.provider_status` and `marketplace.service.status`.
    pub fn from_service(
        providers: Option<&HostedReviewProviderStatusList>,
        services: Option<&ServiceList>,
    ) -> Self {
        let github = providers.and_then(|list| {
            list.providers
                .iter()
                .find(|p| p.provider == Provider::Github)
                .map(|status| match (status.program, status.signed_in) {
                    (HostedReviewProgram::Found, HostedReviewSignedIn::Yes) => {
                        let account = status
                            .accounts
                            .iter()
                            .find(|a| a.active == Some(true))
                            .or_else(|| status.accounts.first())
                            .and_then(|a| a.account.as_deref())
                            .map(|name| format!("Signed in as {name}"))
                            .unwrap_or_else(|| "Signed in".to_owned());
                        ProviderConnection::Connected { detail: account }
                    }
                    (HostedReviewProgram::Missing, _) => ProviderConnection::NotConnected {
                        reason: "GitHub CLI (gh) is not installed on this host.".to_owned(),
                    },
                    _ => ProviderConnection::NotConnected {
                        reason: if status.diagnostic.is_empty() {
                            "Sign in to GitHub with `gh auth login`.".to_owned()
                        } else {
                            status.diagnostic.clone()
                        },
                    },
                })
        });
        let lookup_service = |id: &str, name: &str| -> Option<ProviderConnection> {
            services.and_then(|list| {
                list.services
                    .iter()
                    .find(|s| s.service == id)
                    .map(|s| match s.state {
                        ServiceState::Connected => ProviderConnection::Connected {
                            detail: s
                                .account
                                .clone()
                                .or_else(|| s.detail.clone())
                                .unwrap_or_else(|| format!("{name} connected")),
                        },
                        ServiceState::NotConnected => ProviderConnection::NotConnected {
                            reason: s.detail.clone().unwrap_or_else(|| {
                                format!("Connect {name} in Marketplace > Services or CLI.")
                            }),
                        },
                        ServiceState::Unknown => ProviderConnection::Unknown,
                    })
            })
        };
        Self {
            github,
            linear: lookup_service("linear", "Linear"),
            jira: lookup_service("jira", "Jira"),
        }
    }

    pub fn status_for(&self, filter: TaskSourceFilter) -> Option<&ProviderConnection> {
        match filter {
            TaskSourceFilter::GitHub => self.github.as_ref(),
            TaskSourceFilter::Linear => self.linear.as_ref(),
            TaskSourceFilter::Jira => self.jira.as_ref(),
            _ => None,
        }
    }
}

/// Where an approval item originated (D-WS-24).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApprovalOrigin {
    Workspaces {
        project: String,
        workspace: String,
        branch: Option<String>,
    },
    BotTeam {
        team: String,
        bot: Option<String>,
        task_id: String,
    },
}

impl ApprovalOrigin {
    pub const fn badge_label(&self) -> &'static str {
        match self {
            Self::Workspaces { .. } => "Workspaces",
            Self::BotTeam { .. } => "Bot Team",
        }
    }
}

/// A pending structured chat approval extracted from a watched transcript (X-CH-02, A45).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingChatApproval {
    pub request_id: String,
    pub seq: u64,
    pub approval: Approval,
}

/// One run or Bot Team task waiting for the user's approval or input (STAT-15, D-WS-24).
///
/// Per STAT-15, waiting rows stay in this list regardless of age (no 30-minute expiry rule)
/// until the run reports a non-waiting state or exits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalItem {
    pub id: String,
    pub session_id: Option<String>,
    pub team_id: Option<u32>,
    pub title: String,
    pub detail: String,
    pub agent: Option<Agent>,
    pub agent_name: Option<String>,
    pub origin: ApprovalOrigin,
    pub waiting_since_ms: Option<i64>,
    pub age_label: String,
    pub host_reach: HostReach,
    pub pending_request: Option<PendingChatApproval>,
}

/// Builds the "Needs your approval" list from the live `StoreState` and `task.list` rows.
///
/// STAT-15 rule: any live or unverifiable session whose latest activity is `Waiting` stays in the
/// approval list regardless of how long ago `activity.at_ms` occurred (no 30-minute timeout).
/// Only exited sessions or sessions that reported a non-waiting state leave the list.
pub fn approval_items_from_store(
    state: &StoreState,
    tasks: &[Task],
    now_ms: i64,
) -> Vec<ApprovalItem> {
    let mut items = Vec::new();
    let mut covered_sessions = BTreeSet::new();

    // 1. Bot Team tasks that are waiting for the user (Waiting / Stuck, or linked to a Waiting session).
    for task in tasks {
        let linked_session = task
            .session_id
            .as_deref()
            .and_then(|sid| state.agents.iter().find(|s| s.id == sid));
        let session_waiting = linked_session.is_some_and(is_session_waiting);
        let task_waiting = matches!(task.state, CardState::Waiting | CardState::Stuck);
        if !task_waiting && !session_waiting {
            continue;
        }
        if let Some(session) = linked_session {
            covered_sessions.insert(session.id.clone());
        }
        let team_record = state
            .teams
            .as_deref()
            .and_then(|teams| teams.iter().find(|t| t.team.id == task.team_id));
        let team_name = team_record
            .map(|t| t.team.name.clone())
            .unwrap_or_else(|| "Bot Team".to_owned());
        let bot_name = task.bot_id.as_deref().and_then(|bid| {
            team_record.and_then(|t| t.bots.iter().find(|b| b.id == bid).map(|b| b.name.clone()))
        });
        let agent = linked_session.map(|s| agent_of_kind(&s.kind));
        let agent_name = linked_session.map(|s| kind_display_name(&s.kind, &state.agent_kinds));
        let waiting_since_ms = linked_session
            .and_then(|s| s.activity.as_ref().map(|a| a.at_ms))
            .or(Some(task.updated_at_ms));
        let age_label = waiting_since_ms
            .map(|at| format_relative_age(at, now_ms))
            .unwrap_or_default();
        let detail = build_team_approval_detail(
            &team_name,
            bot_name.as_deref(),
            task.error.as_deref(),
            linked_session.and_then(|s| s.meta.preview.as_deref()),
        );
        let pending_request =
            linked_session.and_then(|s| pending_chat_approval(state.chat.get(&s.id)));
        items.push(ApprovalItem {
            id: format!("task:{}", task.id),
            session_id: task.session_id.clone(),
            team_id: state.team_ids.get(&task.team_id),
            title: task.title.clone(),
            detail,
            agent,
            agent_name,
            origin: ApprovalOrigin::BotTeam {
                team: team_name,
                bot: bot_name,
                task_id: task.id.clone(),
            },
            waiting_since_ms,
            age_label,
            host_reach: HostReach::Connected,
            pending_request,
        });
    }

    // 2. Also include any Bot Team Board cards from `StoreState::teams` if `task.list` hasn't answered yet.
    if tasks.is_empty()
        && let Some(teams) = state.teams.as_deref()
    {
        for record in teams {
            for col in &record.board.columns {
                for card in &col.cards {
                    if !matches!(card.state, CardState::Waiting | CardState::Stuck) {
                        continue;
                    }
                    let key = format!("task:{}", card.id);
                    if items.iter().any(|item| item.id == key) {
                        continue;
                    }
                    let age_label = format_relative_age(card.at_ms, now_ms);
                    let detail = build_team_approval_detail(
                        &record.team.name,
                        card.bot.as_deref(),
                        card.error.as_deref(),
                        None,
                    );
                    items.push(ApprovalItem {
                        id: key,
                        session_id: None,
                        team_id: state.team_ids.get(&record.team.id),
                        title: card.title.clone(),
                        detail,
                        agent: None,
                        agent_name: None,
                        origin: ApprovalOrigin::BotTeam {
                            team: record.team.name.clone(),
                            bot: card.bot.clone(),
                            task_id: card.id.clone(),
                        },
                        waiting_since_ms: Some(card.at_ms),
                        age_label,
                        host_reach: HostReach::Connected,
                        pending_request: None,
                    });
                }
            }
        }
    }

    // 3. Workspaces agent sessions waiting for approval/input (STAT-15: NO 30-minute cutoff).
    for session in &state.agents {
        if covered_sessions.contains(&session.id) || !is_session_waiting(session) {
            continue;
        }
        let workspace = state.workspace(&session.workspace_id);
        let project = workspace
            .and_then(|ws| state.projects.iter().find(|p| p.id == ws.project_id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Conversation".to_owned());
        let workspace_name = workspace
            .map(|ws| ws.name.clone())
            .unwrap_or_else(|| session.workspace_id.clone());
        let branch = workspace
            .and_then(|ws| ws.branch.clone())
            .or_else(|| session.meta.branch.clone());
        let title = session
            .title
            .clone()
            .or_else(|| branch.clone())
            .unwrap_or_else(|| workspace_name.clone());
        let waiting_since_ms = session.activity.as_ref().map(|a| a.at_ms);
        let age_label = waiting_since_ms
            .map(|at| format_relative_age(at, now_ms))
            .unwrap_or_default();
        let pending_request = pending_chat_approval(state.chat.get(&session.id));
        let mut detail = format!("{project} / {workspace_name}");
        if let Some(pending) = &pending_request {
            let summary = if pending.approval.input_summary.trim().is_empty() {
                pending.approval.tool.clone()
            } else {
                format!(
                    "{}: {}",
                    pending.approval.tool, pending.approval.input_summary
                )
            };
            detail = format!("{detail} — {summary}");
        } else if let Some(preview) = session.meta.preview.as_deref()
            && !preview.is_empty()
        {
            detail = format!("{detail} — {preview}");
        }
        items.push(ApprovalItem {
            id: format!("session:{}", session.id),
            session_id: Some(session.id.clone()),
            team_id: None,
            title,
            detail,
            agent: Some(agent_of_kind(&session.kind)),
            agent_name: Some(kind_display_name(&session.kind, &state.agent_kinds)),
            origin: ApprovalOrigin::Workspaces {
                project,
                workspace: workspace_name,
                branch,
            },
            waiting_since_ms,
            age_label,
            host_reach: HostReach::Connected,
            pending_request,
        });
    }

    // Oldest waiting items first so long-waiting runs surface prominently.
    items.sort_by_key(|item| item.waiting_since_ms.unwrap_or(i64::MAX));
    items
}

/// Builds sample approvals when running with `--sample` / `SampleDataSource`.
pub fn approval_items_from_sample(
    snapshot: &ShellSnapshot,
    teams: &TeamsState,
) -> Vec<ApprovalItem> {
    let mut items = Vec::new();
    for project in &snapshot.projects {
        for host in &project.hosts {
            for session in &host.sessions {
                collect_sample_session_approvals(&project.name, &host.reach, session, &mut items);
            }
        }
    }
    for team in teams.teams() {
        for task in &team.tasks {
            if task.column == TeamColumn::Waiting {
                let bot = task
                    .bot
                    .and_then(|bid| team.bot(bid))
                    .map(|b| b.name.clone());
                items.push(ApprovalItem {
                    id: format!("sample-task:{}", task.id.0),
                    session_id: None,
                    team_id: Some(team.id.0),
                    title: task.title.clone(),
                    detail: build_team_approval_detail(
                        &team.name,
                        bot.as_deref(),
                        task.note.as_deref(),
                        None,
                    ),
                    agent: task.bot.and_then(|bid| team.bot(bid)).and_then(|b| b.agent),
                    agent_name: bot.clone(),
                    origin: ApprovalOrigin::BotTeam {
                        team: team.name.clone(),
                        bot,
                        task_id: task.id.0.to_string(),
                    },
                    waiting_since_ms: None,
                    age_label: task.time.clone().unwrap_or_default(),
                    host_reach: task.reach,
                    pending_request: None,
                });
            }
        }
    }
    items
}

fn collect_sample_session_approvals(
    project: &str,
    reach: &HostReach,
    session: &crate::model::shell::SessionRow,
    out: &mut Vec<ApprovalItem>,
) {
    if session.state == AgentState::Waiting {
        let workspace = session
            .branch
            .clone()
            .unwrap_or_else(|| session.workspace_id.clone());
        let detail = match session.preview.as_deref() {
            Some(preview) if !preview.is_empty() => format!("{project} / {workspace} — {preview}"),
            _ => format!("{project} / {workspace}"),
        };
        out.push(ApprovalItem {
            id: format!("sample-session:{}", session.id),
            session_id: Some(session.id.clone()),
            team_id: None,
            title: session.title.clone(),
            detail,
            agent: Some(session.agent),
            agent_name: Some(session.agent_name.clone()),
            origin: ApprovalOrigin::Workspaces {
                project: project.to_owned(),
                workspace,
                branch: session.branch.clone(),
            },
            waiting_since_ms: session.last_activity_ms,
            age_label: "Waiting".to_owned(),
            host_reach: *reach,
            pending_request: None,
        });
    }
    for child in &session.children {
        collect_sample_session_approvals(project, reach, child, out);
    }
}

/// Whether a session is currently waiting for approval/input and has not exited (STAT-15).
/// Notice: intentionally no 30-minute age cutoff for display in the Tasks approvals list.
pub fn is_session_waiting(session: &AgentSession) -> bool {
    if session.execution.state == TerminalState::Exited {
        return false;
    }
    session
        .activity
        .as_ref()
        .is_some_and(|activity| activity.state == ActivityState::Waiting)
}

fn pending_chat_approval(transcript: Option<&ChatTranscript>) -> Option<PendingChatApproval> {
    let transcript = transcript?;
    transcript.items().iter().rev().find_map(|item| {
        if let ChatItemBody::Approval(approval) = &item.body
            && approval.state == ApprovalState::Pending
        {
            Some(PendingChatApproval {
                request_id: approval.request_id.clone(),
                seq: item.seq,
                approval: approval.clone(),
            })
        } else {
            None
        }
    })
}

fn build_team_approval_detail(
    team: &str,
    bot: Option<&str>,
    note: Option<&str>,
    preview: Option<&str>,
) -> String {
    let who = match bot {
        Some(bot) => format!("{team} · {bot}"),
        None => team.to_owned(),
    };
    match note.or(preview) {
        Some(extra) if !extra.is_empty() => format!("{who} — {extra}"),
        _ => who,
    }
}

fn kind_display_name(kind_id: &str, kinds: &[AgentKind]) -> String {
    if let Some(kind) = kinds.iter().find(|k| k.id == kind_id) {
        return kind.name.clone();
    }
    let built_in = crate::model::agent_sessions::built_in_agent_name(&agent_of_kind(kind_id));
    if built_in.is_empty() {
        kind_id.to_owned()
    } else {
        built_in.to_owned()
    }
}

/// Origin kind of a row in the "Open tasks" table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskSourceKind {
    BotTeam { team_id: String, team_name: String },
    Orchestration { run_id: String, run_title: String },
}

/// One unified task row in the "Open tasks" table (SCM-22, D-WS-24).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskListRow {
    pub key: String,
    pub title: String,
    pub body: String,
    pub reference: String,
    pub status_label: String,
    pub agent_state: AgentState,
    pub assignee: String,
    pub updated_at_ms: i64,
    pub updated_label: String,
    pub source: TaskSourceKind,
    pub source_label: String,
    pub raw_task_id: Option<String>,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub error: Option<String>,
    pub can_start: bool,
    pub can_stop: bool,
    pub can_finish: bool,
    pub can_reopen: bool,
}

/// Builds unified task rows from Bot Teams (`task.list` / `StoreState::teams`) and Orchestration Runs (`orchestration.run_*`).
pub fn build_task_rows(
    state: &StoreState,
    tasks: &[Task],
    runs: &[RunDetails],
    now_ms: i64,
) -> Vec<TaskListRow> {
    let mut rows = Vec::new();
    let team_map: BTreeMap<&str, &TeamRecord> = state
        .teams
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|record| (record.team.id.as_str(), record))
        .collect();

    if !tasks.is_empty() {
        for task in tasks {
            let team = team_map.get(task.team_id.as_str()).copied();
            let team_name = team
                .map(|t| t.team.name.clone())
                .unwrap_or_else(|| "Team".to_owned());
            let bot_name = task
                .bot_id
                .as_deref()
                .and_then(|bid| {
                    team.and_then(|t| t.bots.iter().find(|b| b.id == bid).map(|b| b.name.clone()))
                })
                .unwrap_or_else(|| "Unassigned".to_owned());
            let project_name = task.project_id.as_deref().and_then(|pid| {
                team.and_then(|t| {
                    t.projects
                        .iter()
                        .find(|p| p.project.id == pid)
                        .map(|p| p.project.name.clone())
                })
            });
            let source_label = match project_name {
                Some(project) => format!("Board: {team_name} / {project}"),
                None => format!("Board: {team_name}"),
            };
            rows.push(TaskListRow {
                key: format!("team:{}", task.id),
                title: task.title.clone(),
                body: task.body.clone(),
                reference: short_ref(&task.id),
                status_label: task.state.label().to_owned(),
                agent_state: card_state_to_agent_state(task.state, task.outcome),
                assignee: bot_name,
                updated_at_ms: task.updated_at_ms,
                updated_label: format_relative_age(task.updated_at_ms, now_ms),
                source: TaskSourceKind::BotTeam {
                    team_id: task.team_id.clone(),
                    team_name,
                },
                source_label,
                raw_task_id: Some(task.id.clone()),
                session_id: task.session_id.clone(),
                workspace_id: task.workspace_id.clone(),
                error: task.error.clone(),
                can_start: task.column == TaskColumn::Open,
                can_stop: task.column == TaskColumn::Running && task.session_id.is_some(),
                can_finish: task.column != TaskColumn::Done && task.column != TaskColumn::Running,
                can_reopen: task.column == TaskColumn::Done,
            });
        }
    } else if let Some(teams) = state.teams.as_deref() {
        for record in teams {
            for col in &record.board.columns {
                for card in &col.cards {
                    rows.push(TaskListRow {
                        key: format!("team:{}", card.id),
                        title: card.title.clone(),
                        body: String::new(),
                        reference: short_ref(&card.id),
                        status_label: card.state.label().to_owned(),
                        agent_state: card_state_to_agent_state(card.state, None),
                        assignee: card.bot.clone().unwrap_or_else(|| "Unassigned".to_owned()),
                        updated_at_ms: card.at_ms,
                        updated_label: format_relative_age(card.at_ms, now_ms),
                        source: TaskSourceKind::BotTeam {
                            team_id: record.team.id.clone(),
                            team_name: record.team.name.clone(),
                        },
                        source_label: format!("Board: {}", record.team.name),
                        raw_task_id: Some(card.id.clone()),
                        session_id: None,
                        workspace_id: card.workspace_id.clone(),
                        error: card.error.clone(),
                        can_start: col.column == TaskColumn::Open,
                        can_stop: col.column == TaskColumn::Running,
                        can_finish: col.column != TaskColumn::Done
                            && col.column != TaskColumn::Running,
                        can_reopen: col.column == TaskColumn::Done,
                    });
                }
            }
        }
    }

    for details in runs {
        for task in &details.tasks {
            rows.push(run_task_row(details, task, now_ms));
        }
    }

    rows.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
    rows
}

/// Builds sample task rows when running with `--sample` / `SampleTeamsSource`.
pub fn build_sample_task_rows(teams: &TeamsState) -> Vec<TaskListRow> {
    let mut rows = Vec::new();
    for team in teams.teams() {
        for task in &team.tasks {
            let assignee = task
                .bot
                .and_then(|bid| team.bot(bid))
                .map(|b| b.name.clone())
                .unwrap_or_else(|| "Unassigned".to_owned());
            let (status_label, agent_state) = match task.column {
                TeamColumn::Open => ("Not started", AgentState::Idle),
                TeamColumn::Running => ("Working", AgentState::Running),
                TeamColumn::Waiting => ("Waiting for you", AgentState::Waiting),
                TeamColumn::Done => ("Done", AgentState::Done),
            };
            rows.push(TaskListRow {
                key: format!("sample-task:{}", task.id.0),
                title: task.title.clone(),
                body: task.note.clone().unwrap_or_default(),
                reference: format!("T-{}", task.id.0),
                status_label: status_label.to_owned(),
                agent_state,
                assignee,
                updated_at_ms: 0,
                updated_label: task.time.clone().unwrap_or_else(|| "—".to_owned()),
                source: TaskSourceKind::BotTeam {
                    team_id: team.id.0.to_string(),
                    team_name: team.name.clone(),
                },
                source_label: format!("Board: {}", team.name),
                raw_task_id: None,
                session_id: None,
                workspace_id: None,
                error: task.note.clone(),
                can_start: false,
                can_stop: false,
                can_finish: false,
                can_reopen: false,
            });
        }
    }
    rows
}

fn run_task_row(details: &RunDetails, task: &RunTask, now_ms: i64) -> TaskListRow {
    let run_title = if details.run.title.trim().is_empty() {
        short_ref(&details.run.id)
    } else {
        details.run.title.clone()
    };
    TaskListRow {
        key: format!("run:{}", task.id),
        title: task.title.clone(),
        body: task.body.clone(),
        reference: short_ref(&task.id),
        status_label: run_task_status_label(task.status).to_owned(),
        agent_state: run_task_agent_state(task.status),
        assignee: format!("Run ({} bound)", details.terminals.len()),
        updated_at_ms: task.updated_at_ms,
        updated_label: format_relative_age(task.updated_at_ms, now_ms),
        source: TaskSourceKind::Orchestration {
            run_id: details.run.id.clone(),
            run_title: run_title.clone(),
        },
        source_label: format!("Run: {run_title}"),
        raw_task_id: None,
        session_id: None,
        workspace_id: None,
        error: None,
        can_start: false,
        can_stop: false,
        can_finish: false,
        can_reopen: false,
    }
}

/// Filters `rows` by the selected source filter and case-insensitive search query.
pub fn filter_task_rows<'a>(
    rows: &'a [TaskListRow],
    source: TaskSourceFilter,
    query: &str,
) -> Vec<&'a TaskListRow> {
    let needle = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| match source {
            TaskSourceFilter::All => true,
            TaskSourceFilter::BotTeams => matches!(row.source, TaskSourceKind::BotTeam { .. }),
            TaskSourceFilter::Orchestration => {
                matches!(row.source, TaskSourceKind::Orchestration { .. })
            }
            TaskSourceFilter::GitHub | TaskSourceFilter::Linear | TaskSourceFilter::Jira => false,
        })
        .filter(|row| {
            if needle.is_empty() {
                return true;
            }
            row.title.to_lowercase().contains(&needle)
                || row.reference.to_lowercase().contains(&needle)
                || row.assignee.to_lowercase().contains(&needle)
                || row.source_label.to_lowercase().contains(&needle)
                || row.status_label.to_lowercase().contains(&needle)
        })
        .collect()
}

/// Counts tasks per source filter for the source picker badges.
pub fn count_by_source(rows: &[TaskListRow], source: TaskSourceFilter) -> usize {
    match source {
        TaskSourceFilter::All => rows.len(),
        TaskSourceFilter::BotTeams => rows
            .iter()
            .filter(|r| matches!(r.source, TaskSourceKind::BotTeam { .. }))
            .count(),
        TaskSourceFilter::Orchestration => rows
            .iter()
            .filter(|r| matches!(r.source, TaskSourceKind::Orchestration { .. }))
            .count(),
        TaskSourceFilter::GitHub | TaskSourceFilter::Linear | TaskSourceFilter::Jira => 0,
    }
}

fn card_state_to_agent_state(state: CardState, outcome: Option<Outcome>) -> AgentState {
    match state {
        CardState::NotStarted | CardState::Stopped => AgentState::Idle,
        CardState::Working => AgentState::Running,
        CardState::Waiting => AgentState::Waiting,
        CardState::Stuck => AgentState::Error,
        CardState::Done => {
            if outcome == Some(Outcome::Failure) {
                AgentState::Error
            } else {
                AgentState::Done
            }
        }
        CardState::Unknown => AgentState::Idle,
    }
}

fn run_task_status_label(status: RunTaskStatus) -> &'static str {
    match status {
        RunTaskStatus::Pending => "Pending",
        RunTaskStatus::Ready => "Ready",
        RunTaskStatus::Dispatched => "Dispatched",
        RunTaskStatus::Completed => "Completed",
        RunTaskStatus::Failed => "Failed",
        RunTaskStatus::Blocked => "Blocked",
        RunTaskStatus::Unknown => "Unknown",
    }
}

fn run_task_agent_state(status: RunTaskStatus) -> AgentState {
    match status {
        RunTaskStatus::Pending | RunTaskStatus::Ready => AgentState::Idle,
        RunTaskStatus::Dispatched => AgentState::Running,
        RunTaskStatus::Completed => AgentState::Done,
        RunTaskStatus::Failed => AgentState::Error,
        RunTaskStatus::Blocked => AgentState::Waiting,
        RunTaskStatus::Unknown => AgentState::Idle,
    }
}

fn short_ref(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.chars().count() <= 8 {
        trimmed.to_owned()
    } else {
        trimmed.chars().take(8).collect()
    }
}

/// Formats an epoch timestamp relative to `now_ms` for display. Never hides stale waiting runs.
pub fn format_relative_age(at_ms: i64, now_ms: i64) -> String {
    if at_ms <= 0 || now_ms <= at_ms {
        return "Just now".to_owned();
    }
    let elapsed_secs = (now_ms - at_ms) / 1000;
    if elapsed_secs < 60 {
        return "Just now".to_owned();
    }
    let mins = elapsed_secs / 60;
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = hours / 24;
    format!("{days}d ago")
}

/// The project choices offered in the Workspaces placement bar on Tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TasksProjectChoice {
    Project(String),
    NoProject,
}

/// Resolves the project options for the Workspaces placement bar.
pub fn workspace_project_options(
    projects: &[Project],
    no_project_offered: bool,
) -> (Vec<String>, Vec<TasksProjectChoice>) {
    let mut labels = Vec::new();
    let mut choices = Vec::new();
    for project in projects {
        labels.push(project.name.clone());
        choices.push(TasksProjectChoice::Project(project.id.clone()));
    }
    if no_project_offered {
        labels.push("No project".to_owned());
        choices.push(TasksProjectChoice::NoProject);
    }
    (labels, choices)
}

/// Resolves the workspace list or fallback `StoreState` helper for testing.
pub fn workspace_branch_label(workspace: &Workspace) -> String {
    workspace
        .branch
        .clone()
        .unwrap_or_else(|| workspace.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent, base_agent_session, project, team, workspace};
    use massorca_protocol::methods::agents::{Activity, ActivitySource};
    use massorca_protocol::methods::orchestration::OrchestrationRun;
    use massorca_protocol::methods::tasks::TaskOrigin;

    fn sample_task(id: &str, team_id: &str, title: &str) -> Task {
        Task {
            id: id.to_owned(),
            team_id: team_id.to_owned(),
            project_id: None,
            bot_id: None,
            title: title.to_owned(),
            body: String::new(),
            origin: TaskOrigin::Cli,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            column: TaskColumn::Open,
            state: CardState::NotStarted,
            last_known: false,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    fn sample_run(id: &str, title: &str) -> OrchestrationRun {
        OrchestrationRun {
            id: id.to_owned(),
            title: title.to_owned(),
            created_at_ms: 1,
        }
    }

    fn sample_run_task(id: &str, run_id: &str, title: &str) -> RunTask {
        RunTask {
            id: id.to_owned(),
            run_id: run_id.to_owned(),
            title: title.to_owned(),
            body: String::new(),
            status: RunTaskStatus::Pending,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    #[test]
    fn waiting_sessions_older_than_30_minutes_stay_in_approvals_list_per_stat_15() {
        let mut state = StoreState {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![workspace("w1", "p1", "fix-auth", 1)],
            ..StoreState::default()
        };

        let now_ms = 1_700_000_000_000_i64;
        let forty_five_min_ago = now_ms - (45 * 60 * 1000);
        let five_hours_ago = now_ms - (5 * 60 * 60 * 1000);

        let mut old_waiting = agent("s-45m", "w1", 1);
        old_waiting.kind = "claude".to_owned();
        old_waiting.execution.state = TerminalState::Live;
        old_waiting.title = Some("Needs shell approval".to_owned());
        old_waiting.activity = Some(Activity {
            state: ActivityState::Waiting,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: forty_five_min_ago,
            seen_at_ms: None,
        });

        let mut very_old_unverifiable = agent("s-5h", "w1", 2);
        very_old_unverifiable.kind = "codex".to_owned();
        very_old_unverifiable.execution.state = TerminalState::Unverifiable;
        very_old_unverifiable.title = Some("Stale host wait".to_owned());
        very_old_unverifiable.activity = Some(Activity {
            state: ActivityState::Waiting,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: five_hours_ago,
            seen_at_ms: None,
        });

        let mut exited_waiting = agent("s-exit", "w1", 3);
        exited_waiting.kind = "claude".to_owned();
        exited_waiting.execution.state = TerminalState::Exited;
        exited_waiting.title = Some("Closed pane".to_owned());
        exited_waiting.activity = Some(Activity {
            state: ActivityState::Waiting,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: forty_five_min_ago,
            seen_at_ms: None,
        });

        let mut working = agent("s-work", "w1", 4);
        working.kind = "claude".to_owned();
        working.execution.state = TerminalState::Live;
        working.activity = Some(Activity {
            state: ActivityState::Working,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: now_ms - 1000,
            seen_at_ms: None,
        });

        state.agents = vec![old_waiting, very_old_unverifiable, exited_waiting, working];
        let approvals = approval_items_from_store(&state, &[], now_ms);

        assert_eq!(approvals.len(), 2);
        assert_eq!(approvals[0].id, "session:s-5h");
        assert_eq!(approvals[0].age_label, "5h ago");
        assert_eq!(approvals[1].id, "session:s-45m");
        assert_eq!(approvals[1].age_label, "45m ago");
    }

    #[test]
    fn bot_team_task_linked_to_waiting_session_produces_one_bot_team_approval() {
        let mut state = StoreState {
            teams: Some(vec![team("t1", "Desarrollo")]),
            ..StoreState::default()
        };
        state.team_ids.register(&state.teams.as_ref().unwrap()[0]);

        let now_ms = 5_000_000;
        let mut session = base_agent_session();
        session.id = "s-team".to_owned();
        session.kind = "claude".to_owned();
        session.workspace_id = "w-team".to_owned();
        session.execution.state = TerminalState::Live;
        session.activity = Some(Activity {
            state: ActivityState::Waiting,
            outcome: None,
            source: ActivitySource::Hook,
            at_ms: now_ms - 120_000,
            seen_at_ms: None,
        });
        state.agents = vec![session];

        let mut task = sample_task("task-1", "t1", "Approve deployment");
        task.session_id = Some("s-team".to_owned());
        task.state = CardState::Waiting;
        task.column = TaskColumn::Waiting;

        let approvals = approval_items_from_store(&state, &[task], now_ms);
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].origin.badge_label(), "Bot Team");
        assert_eq!(approvals[0].session_id.as_deref(), Some("s-team"));
        assert_eq!(approvals[0].age_label, "2m ago");
    }

    #[test]
    fn task_rows_combine_bot_team_tasks_and_orchestration_runs_and_filter_by_source() {
        let state = StoreState {
            teams: Some(vec![team("t1", "Desarrollo")]),
            ..StoreState::default()
        };

        let mut t1 = sample_task("task-abc12345", "t1", "Write auth tests");
        t1.updated_at_ms = 1000;

        let run = sample_run("run-1", "Release checklist");
        let mut rt = sample_run_task("rt-1", "run-1", "Verify Windows build");
        rt.status = RunTaskStatus::Blocked;
        rt.updated_at_ms = 2000;

        let details = RunDetails {
            run,
            tasks: vec![rt],
            terminals: vec!["term-1".to_owned()],
        };

        let rows = build_task_rows(&state, &[t1], &[details], 5000);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title, "Verify Windows build");
        assert_eq!(rows[1].title, "Write auth tests");

        assert_eq!(
            filter_task_rows(&rows, TaskSourceFilter::BotTeams, "").len(),
            1
        );
        assert_eq!(
            filter_task_rows(&rows, TaskSourceFilter::Orchestration, "").len(),
            1
        );
        assert_eq!(
            filter_task_rows(&rows, TaskSourceFilter::All, "windows").len(),
            1
        );
        assert_eq!(
            filter_task_rows(&rows, TaskSourceFilter::GitHub, "").len(),
            0
        );
    }
}
