//! The Tasks page (SCM-22, STAT-15, PLAT-30, D-WS-24, agreements A8, A31, A45).
//!
//! Renders:
//! 1. A centered 760 px creation bar switching between Workspaces (Host, Project, Branch/New worktree + Composer)
//!    and Bot Teams (Team, Team project, Bot + Start now / Later + Composer).
//! 2. "Needs your approval" cards (STAT-15: waiting sessions stay visible regardless of age — no 30m expiry),
//!    with inline Review (`approval_card` + Approve/Always/Deny) and Go to session actions.
//! 3. "Open tasks" searchable `TableView` with source picker (`All sources`, `Bot Teams`, `Runs`, `GitHub`,
//!    `Linear`, `Jira`) and a selected task detail/action bar.

use std::fmt;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use massorca_protocol::methods::chat::ApprovalState as WireApprovalState;
use massorca_protocol::methods::hosted_review::{
    HostedReviewProviderStatus, HostedReviewProviderStatusList,
};
use massorca_protocol::methods::hosted_services::ServiceList;
use massorca_protocol::methods::orchestration::RunDetails;
use massorca_protocol::methods::tasks::{Task, TaskCreateParams, TaskListParams, TaskOrigin};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize};
use massorca_ui::components::agent_status::{
    AgentState as UiAgentState, AgentStatus, AgentStatusSize,
};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::composer::{Composer, ComposerEvent};
use massorca_ui::components::empty_state::{EmptyState, EmptyStateVariant};
use massorca_ui::components::model_picker::{Choice, PickerState};
use massorca_ui::components::search_field::{SearchField, SearchFieldEvent};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::table::{
    TableCell, TableColumn, TableDensity, TableEvent, TableRow, TableState, TableStatus, TableView,
};
use massorca_ui::components::transcript::approval::approval_card;
use massorca_ui::components::transcript::{
    ApprovalRow, ApprovalState as UiApprovalState, TranscriptAction,
};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, LAYOUT_PAGE_DEFAULT, Palette, RADIUS_LG, RADIUS_MD, SPACE_1,
    SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_HEADING,
    TYPE_LABEL, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use super::rail::agent_kind;
use super::start_page::refuse_send;
use super::start_placement::{placement_card, readonly_pill};
use crate::model::canvas::Canvas;
use crate::model::home_start::{
    NameOffers, WorkspaceDetails, create_params, home_start_params, no_project_start_params,
};
use crate::model::navigation::{MarketplacePage, Page};
use crate::model::service_view::LOCAL_HOST;
use crate::model::shell::{AgentState as ShellAgentState, HostReach};
use crate::model::start_page::{StartMode, StartingSession};
use crate::model::tasks::{
    ApprovalItem, PendingChatApproval, ProviderConnection, SourceStatuses, TaskListRow,
    TaskSourceFilter, TaskSourceKind, TasksCreateMode, TasksProjectChoice,
    approval_items_from_sample, approval_items_from_store, build_sample_task_rows, build_task_rows,
    filter_task_rows, workspace_branch_label, workspace_project_options,
};
use crate::model::teams::{TeamId, TeamPage};
use crate::model::usage::now_ms;
use crate::service::Refusal;
use crate::service::create_for_start;

/// Synthetic workspace key stored in `Shell::start_composers` so the Workspaces composer on Tasks
/// reuses the Start page's agent/model/access/chat-mode wiring without duplicating it.
pub(super) const TASKS_START: &str = "__tasks__";

const NOT_CONNECTED_BOT_TASK: &str = "Connect to MassOrca to create Bot Team tasks.";
const NO_TEAMS_YET: &str = "Create a Bot Team first to post tasks here.";
const TABLE_HEIGHT: f32 = 340.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum WorkspaceBranchChoice {
    NewWorktree,
    InPlace,
    ExistingWorkspace(String),
    NoWorktree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BotTaskAction {
    Start,
    Stop,
    Done,
    Reopen,
}

/// Shell state backing the Tasks full page.
pub(super) struct TasksPageState {
    mode: TasksCreateMode,
    ws_host_focus: FocusHandle,
    ws_project_select: Entity<SelectView>,
    ws_project_sub: Subscription,
    ws_project_sig: Vec<String>,
    ws_project_choices: Vec<TasksProjectChoice>,
    ws_selected_project: Option<TasksProjectChoice>,
    ws_branch_select: Entity<SelectView>,
    ws_branch_sub: Subscription,
    ws_branch_sig: (bool, Vec<String>),
    ws_branch_choices: Vec<WorkspaceBranchChoice>,
    ws_selected_branch: WorkspaceBranchChoice,
    bot_composer: Entity<Composer>,
    _bot_composer_sub: Subscription,
    bot_start_now: bool,
    bot_submitting: bool,
    bot_composer_notice: Option<String>,
    bot_team_select: Entity<SelectView>,
    bot_team_sub: Subscription,
    bot_team_sig: Vec<String>,
    bot_team_ids: Vec<String>,
    selected_team_id: Option<String>,
    bot_project_select: Entity<SelectView>,
    bot_project_sub: Subscription,
    bot_project_sig: Vec<String>,
    bot_project_choices: Vec<Option<String>>,
    selected_team_project: Option<String>,
    bot_assignee_select: Entity<SelectView>,
    bot_assignee_sub: Subscription,
    bot_assignee_sig: Vec<String>,
    bot_assignee_choices: Vec<Option<String>>,
    selected_bot: Option<String>,
    source_filter: TaskSourceFilter,
    search_field: Entity<SearchField>,
    _search_sub: Subscription,
    search_query: String,
    table: Entity<TableView>,
    _table_sub: Subscription,
    selected_task_key: Option<String>,
    on_screen: bool,
    loading: bool,
    refresh_seq: u64,
    last_team_fingerprint: usize,
    tasks: Vec<Task>,
    orchestration_runs: Vec<RunDetails>,
    provider_statuses: Vec<HostedReviewProviderStatus>,
    hosted_services: Option<ServiceList>,
    rpc_error: Option<String>,
    task_action_notice: Option<String>,
    reviewing_approval_id: Option<String>,
    watched_session: Option<String>,
}

impl fmt::Debug for TasksPageState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TasksPageState")
            .field("mode", &self.mode)
            .field("source_filter", &self.source_filter)
            .field("on_screen", &self.on_screen)
            .field("loading", &self.loading)
            .field("tasks", &self.tasks.len())
            .field("orchestration_runs", &self.orchestration_runs.len())
            .finish_non_exhaustive()
    }
}

impl TasksPageState {
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let ws_host_focus = cx.focus_handle().tab_stop(true);
        let ws_project_select = cx.new(|cx| {
            SelectView::new(Vec::<SharedString>::new(), cx)
                .label("Project")
                .placeholder("Choose a project")
                .empty_text("No projects yet")
        });
        let ws_project_sub = subscribe_ws_project(&ws_project_select, cx);

        let ws_branch_select = cx.new(|cx| {
            SelectView::new(["New worktree (from base)"], cx)
                .label("Branch mode")
                .selected(Some(0))
        });
        let ws_branch_sub = subscribe_ws_branch(&ws_branch_select, cx);

        let shell_weak = cx.entity().downgrade();
        let bot_picker = PickerState::new(
            Vec::new(),
            Choice {
                model: SharedString::default(),
                effort: None,
                fast: false,
            },
        );
        let bot_composer = cx.new(move |cx| {
            let launch_weak = shell_weak.clone();
            Composer::new(bot_picker, Vec::new(), cx)
                .model_picker(false)
                .attach(false)
                .voice(false)
                .queueing(false)
                .joined_top(true)
                .leading_control(move |_, cx| bot_launch_switch(&launch_weak, cx))
        });
        let _bot_composer_sub = cx.subscribe(&bot_composer, |shell, composer, event, cx| {
            if let ComposerEvent::Send(prompt) = event {
                let prompt = prompt.clone();
                let composer = composer.clone();
                composer.update(cx, |composer, cx| composer.set_draft("", cx));
                shell.start_bot_task_from_tasks(&prompt, composer, cx);
            }
        });

        let bot_team_select = cx.new(|cx| {
            SelectView::new(Vec::<SharedString>::new(), cx)
                .label("Team")
                .placeholder("Choose a team")
                .empty_text("No Bot Teams yet")
        });
        let bot_team_sub = subscribe_bot_team(&bot_team_select, cx);

        let bot_project_select = cx.new(|cx| {
            SelectView::new(["No team project"], cx)
                .label("Team project")
                .selected(Some(0))
        });
        let bot_project_sub = subscribe_bot_project(&bot_project_select, cx);

        let bot_assignee_select = cx.new(|cx| {
            SelectView::new(["Unassigned"], cx)
                .label("Bot")
                .selected(Some(0))
        });
        let bot_assignee_sub = subscribe_bot_assignee(&bot_assignee_select, cx);

        let search_field =
            cx.new(|cx| SearchField::new("Filter tasks by title, run, bot, or ref", cx));
        let _search_sub =
            cx.subscribe(
                &search_field,
                |shell, _, event: &SearchFieldEvent, cx| match event {
                    SearchFieldEvent::Search(query) => {
                        shell.tasks.search_query = query.to_string();
                        cx.notify();
                    }
                    SearchFieldEvent::Submitted => {
                        cx.notify();
                    }
                },
            );

        let columns = vec![
            TableColumn::new("Task").sortable(),
            TableColumn::new("Source").sortable(),
            TableColumn::new("Owner").sortable(),
            TableColumn::new("Status").sortable(),
            TableColumn::new("Updated").numeric().sortable(),
        ];
        let table = cx.new(|cx| {
            TableView::new(
                "tasks-open-table",
                "Open tasks",
                TableState::new(columns, Vec::new()),
                cx,
            )
            .density(TableDensity::Default)
        });
        let _table_sub = cx.subscribe(&table, |shell, _, event: &TableEvent, cx| match event {
            TableEvent::Selected(key) | TableEvent::Opened(key) => {
                shell.tasks.selected_task_key = Some(key.to_string());
                cx.notify();
            }
            TableEvent::EmptyAction => {
                shell.tasks.source_filter = TaskSourceFilter::All;
                shell.tasks.search_query.clear();
                cx.notify();
            }
            TableEvent::Retry => {
                shell.refresh_tasks_data(cx);
            }
            TableEvent::Sorted(_) | TableEvent::Checked { .. } | TableEvent::Action { .. } => {}
        });

        Self {
            mode: TasksCreateMode::Workspaces,
            ws_host_focus,
            ws_project_select,
            ws_project_sub,
            ws_project_sig: Vec::new(),
            ws_project_choices: Vec::new(),
            ws_selected_project: None,
            ws_branch_select,
            ws_branch_sub,
            ws_branch_sig: (false, Vec::new()),
            ws_branch_choices: vec![WorkspaceBranchChoice::NewWorktree],
            ws_selected_branch: WorkspaceBranchChoice::NewWorktree,
            bot_composer,
            _bot_composer_sub,
            bot_start_now: true,
            bot_submitting: false,
            bot_composer_notice: None,
            bot_team_select,
            bot_team_sub,
            bot_team_sig: Vec::new(),
            bot_team_ids: Vec::new(),
            selected_team_id: None,
            bot_project_select,
            bot_project_sub,
            bot_project_sig: Vec::new(),
            bot_project_choices: vec![None],
            selected_team_project: None,
            bot_assignee_select,
            bot_assignee_sub,
            bot_assignee_sig: Vec::new(),
            bot_assignee_choices: vec![None],
            selected_bot: None,
            source_filter: TaskSourceFilter::All,
            search_field,
            _search_sub,
            search_query: String::new(),
            table,
            _table_sub,
            selected_task_key: None,
            on_screen: false,
            loading: false,
            refresh_seq: 0,
            last_team_fingerprint: 0,
            tasks: Vec::new(),
            orchestration_runs: Vec::new(),
            provider_statuses: Vec::new(),
            hosted_services: None,
            rpc_error: None,
            task_action_notice: None,
            reviewing_approval_id: None,
            watched_session: None,
        }
    }
}

fn subscribe_ws_project(select: &Entity<SelectView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(select, |shell, _, event: &SelectEvent, cx| {
        if let SelectEvent::Changed(index) = *event
            && let Some(choice) = shell.tasks.ws_project_choices.get(index).cloned()
        {
            shell.tasks.ws_selected_project = Some(choice);
            cx.notify();
        }
    })
}

fn subscribe_ws_branch(select: &Entity<SelectView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(select, |shell, _, event: &SelectEvent, cx| {
        if let SelectEvent::Changed(index) = *event
            && let Some(choice) = shell.tasks.ws_branch_choices.get(index).cloned()
        {
            shell.tasks.ws_selected_branch = choice;
            cx.notify();
        }
    })
}

fn subscribe_bot_team(select: &Entity<SelectView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(select, |shell, _, event: &SelectEvent, cx| {
        if let SelectEvent::Changed(index) = *event
            && let Some(team_id) = shell.tasks.bot_team_ids.get(index).cloned()
        {
            if shell.tasks.selected_team_id.as_deref() != Some(&team_id) {
                shell.tasks.selected_team_id = Some(team_id);
                shell.tasks.selected_team_project = None;
                shell.tasks.selected_bot = None;
            }
            cx.notify();
        }
    })
}

fn subscribe_bot_project(select: &Entity<SelectView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(select, |shell, _, event: &SelectEvent, cx| {
        if let SelectEvent::Changed(index) = *event
            && let Some(choice) = shell.tasks.bot_project_choices.get(index).cloned()
        {
            shell.tasks.selected_team_project = choice;
            cx.notify();
        }
    })
}

fn subscribe_bot_assignee(select: &Entity<SelectView>, cx: &mut Context<Shell>) -> Subscription {
    cx.subscribe(select, |shell, _, event: &SelectEvent, cx| {
        if let SelectEvent::Changed(index) = *event
            && let Some(choice) = shell.tasks.bot_assignee_choices.get(index).cloned()
        {
            shell.tasks.selected_bot = choice;
            cx.notify();
        }
    })
}

fn bot_launch_switch(shell: &gpui::WeakEntity<Shell>, cx: &App) -> AnyElement {
    let start_now = shell
        .upgrade()
        .is_none_or(|s| s.read(cx).tasks.bot_start_now);
    let shell = shell.clone();
    SegmentedControl::new(
        "tasks-bot-launch-mode",
        "tasks-bot-launch-mode-group",
        vec![
            Segment::icon_text(IconName::Play, "Start now"),
            Segment::icon_text(IconName::Clock, "Later"),
        ],
    )
    .selected(usize::from(!start_now))
    .style(SegmentedStyle::Sunken)
    .on_change(move |index, _, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.tasks.bot_start_now = index == 0;
            cx.notify();
        });
    })
    .into_any_element()
}

/// Frame passed to `tasks::page` when `Canvas::Page(Page::Tasks)` is active.
pub struct TasksFrame {
    shell: gpui::WeakEntity<Shell>,
    mode: TasksCreateMode,
    ws_host_focus: FocusHandle,
    ws_project_select: Entity<SelectView>,
    ws_branch_select: Entity<SelectView>,
    ws_composer: Entity<Composer>,
    bot_composer: Entity<Composer>,
    bot_team_select: Entity<SelectView>,
    bot_project_select: Entity<SelectView>,
    bot_assignee_select: Entity<SelectView>,
    bot_composer_notice: Option<String>,
    approvals: Vec<ApprovalItem>,
    reviewing_id: Option<String>,
    source_filter: TaskSourceFilter,
    source_counts: [usize; 6],
    source_statuses: SourceStatuses,
    search_field: Entity<SearchField>,
    filtered_count: usize,
    total_count: usize,
    table: Entity<TableView>,
    selected_row: Option<TaskListRow>,
    selected_team_ui_id: Option<u32>,
    loading: bool,
    connected: bool,
    rpc_error: Option<String>,
    task_action_notice: Option<String>,
}

impl Shell {
    /// Returns whether the Tasks Workspaces placement bar has a target ready for Launch.
    pub(super) fn tasks_workspace_ready(&self, cx: &App) -> bool {
        let state = self.store.read(cx).state();
        match &self.tasks.ws_selected_project {
            Some(TasksProjectChoice::NoProject) => state.agent_no_project,
            Some(TasksProjectChoice::Project(id)) => state.projects.iter().any(|p| &p.id == id),
            None => !state.projects.is_empty() || state.agent_no_project,
        }
    }

    /// Loads or refreshes Tasks page RPC data on entry and whenever Bot Teams metadata updates.
    pub(super) fn ensure_tasks_loaded(&mut self, cx: &mut Context<Self>) {
        let visible = self.model.canvas() == Canvas::Page(Page::Tasks);
        if !visible {
            if self.tasks.on_screen {
                self.tasks.on_screen = false;
                self.close_task_review(cx);
            }
            return;
        }
        let team_fp = self
            .store
            .read(cx)
            .state()
            .teams
            .as_deref()
            .map_or(0, |teams| {
                teams.iter().map(|t| t.board.columns.len() + 1).sum()
            });
        let entering = !self.tasks.on_screen;
        self.tasks.on_screen = true;
        if (entering || team_fp != self.tasks.last_team_fingerprint) && self.service.is_some() {
            self.tasks.last_team_fingerprint = team_fp;
            self.refresh_tasks_data(cx);
        }
    }

    /// Refreshes Bot Team tasks, orchestration runs, and tracker provider statuses via bridge RPCs.
    pub(super) fn refresh_tasks_data(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        self.tasks.refresh_seq = self.tasks.refresh_seq.wrapping_add(1);
        let seq = self.tasks.refresh_seq;
        self.tasks.loading = true;
        self.tasks.rpc_error = None;
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let tasks_res = service.tasks_list(TaskListParams::default()).await;
            let runs_res = service.orchestration_runs_with_tasks().await;
            let providers_res = service.hosted_provider_status().await;
            let services_res = service.hosted_services(None).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.tasks.refresh_seq != seq {
                    return;
                }
                shell.tasks.loading = false;
                let mut errors = Vec::new();
                match tasks_res {
                    Ok(tasks) => shell.tasks.tasks = tasks,
                    Err(refusal) => errors.push(refusal.sentence()),
                }
                match runs_res {
                    Ok(runs) => shell.tasks.orchestration_runs = runs,
                    Err(refusal) => errors.push(refusal.sentence()),
                }
                match providers_res {
                    Ok(providers) => shell.tasks.provider_statuses = providers,
                    Err(_) => shell.tasks.provider_statuses.clear(),
                }
                if let Ok(list) = services_res {
                    shell.tasks.hosted_services = Some(list);
                }
                shell.tasks.rpc_error = if errors.is_empty() {
                    None
                } else {
                    Some(errors.join(" "))
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Synchronizes SelectViews, Composers, approvals, and TableView rows for the active Tasks frame.
    pub(super) fn tasks_frame(
        &mut self,
        shell: &gpui::WeakEntity<Shell>,
        cx: &mut Context<Self>,
    ) -> TasksFrame {
        self.sync_tasks_controls(cx);

        let ws_composer = self.start_composer(TASKS_START, cx);
        let now = now_ms();
        let connected = self.service.is_some();

        let (approvals, all_rows, source_statuses) = if connected {
            let state = self.store.read(cx).state();
            let approvals = approval_items_from_store(state, &self.tasks.tasks, now);
            let rows = build_task_rows(
                state,
                &self.tasks.tasks,
                &self.tasks.orchestration_runs,
                now,
            );
            let provider_list = HostedReviewProviderStatusList {
                providers: self.tasks.provider_statuses.clone(),
            };
            let statuses = SourceStatuses::from_service(
                Some(&provider_list),
                self.tasks.hosted_services.as_ref(),
            );
            (approvals, rows, statuses)
        } else {
            let snapshot = self.model.snapshot();
            let teams = self.model.teams();
            let approvals = approval_items_from_sample(snapshot, teams);
            let rows = build_sample_task_rows(teams);
            (approvals, rows, SourceStatuses::default())
        };

        if let Some(review_id) = self.tasks.reviewing_approval_id.clone()
            && !approvals.iter().any(|item| item.id == review_id)
        {
            self.close_task_review(cx);
        }

        let mut source_counts = [0usize; 6];
        for (idx, filter) in TaskSourceFilter::ALL.into_iter().enumerate() {
            source_counts[idx] = filter_task_rows(&all_rows, filter, "").len();
        }
        let filtered_rows = filter_task_rows(
            &all_rows,
            self.tasks.source_filter,
            &self.tasks.search_query,
        );
        let filtered_count = filtered_rows.len();
        let total_count = all_rows.len();

        let selected_row = self
            .tasks
            .selected_task_key
            .as_deref()
            .and_then(|key| filtered_rows.iter().copied().find(|row| row.key == key))
            .or_else(|| filtered_rows.first().copied())
            .cloned();
        let selected_team_ui_id = selected_row.as_ref().and_then(|row| match &row.source {
            TaskSourceKind::BotTeam { team_id, .. } => {
                if connected {
                    self.store.read(cx).state().team_ids.get(team_id)
                } else {
                    team_id.parse::<u32>().ok()
                }
            }
            TaskSourceKind::Orchestration { .. } => None,
        });
        if let Some(first) = &selected_row {
            self.tasks.selected_task_key = Some(first.key.clone());
        } else {
            self.tasks.selected_task_key = None;
        }

        let table_rows: Vec<TableRow> = filtered_rows
            .iter()
            .copied()
            .map(task_row_to_table_row)
            .collect();
        let filter = self.tasks.source_filter;
        let query_empty = self.tasks.search_query.trim().is_empty();
        let status = if self.tasks.loading && total_count == 0 {
            TableStatus::Loading
        } else if self.tasks.rpc_error.is_some() && total_count == 0 {
            TableStatus::Error
        } else if table_rows.is_empty() {
            empty_table_status(filter, query_empty, &source_statuses)
        } else {
            TableStatus::Ready
        };
        self.tasks.table.update(cx, |table, cx| {
            table.set_rows(table_rows, cx);
            table.set_status(status, cx);
        });
        let count_hint = (!query_empty).then_some(filtered_count);
        self.tasks
            .search_field
            .update(cx, |field, cx| field.set_result_count(count_hint, cx));

        TasksFrame {
            shell: shell.clone(),
            mode: self.tasks.mode,
            ws_host_focus: self.tasks.ws_host_focus.clone(),
            ws_project_select: self.tasks.ws_project_select.clone(),
            ws_branch_select: self.tasks.ws_branch_select.clone(),
            ws_composer,
            bot_composer: self.tasks.bot_composer.clone(),
            bot_team_select: self.tasks.bot_team_select.clone(),
            bot_project_select: self.tasks.bot_project_select.clone(),
            bot_assignee_select: self.tasks.bot_assignee_select.clone(),
            bot_composer_notice: self.tasks.bot_composer_notice.clone(),
            approvals,
            reviewing_id: self.tasks.reviewing_approval_id.clone(),
            source_filter: self.tasks.source_filter,
            source_counts,
            source_statuses,
            search_field: self.tasks.search_field.clone(),
            filtered_count,
            total_count,
            table: self.tasks.table.clone(),
            selected_row,
            selected_team_ui_id,
            loading: self.tasks.loading,
            connected,
            rpc_error: self.tasks.rpc_error.clone(),
            task_action_notice: self.tasks.task_action_notice.clone(),
        }
    }

    fn sync_tasks_controls(&mut self, cx: &mut Context<Self>) {
        // 1. Workspaces placement bar options (projects + branches).
        let (ws_proj_labels, ws_proj_choices, branch_sig, branch_choices) = {
            let state = self.store.read(cx).state();
            let (labels, choices) =
                workspace_project_options(&state.projects, state.agent_no_project);
            let selected_proj = match &self.tasks.ws_selected_project {
                Some(prev) if choices.contains(prev) => Some(prev.clone()),
                _ => choices.first().cloned(),
            };
            let mut b_labels = Vec::new();
            let mut b_choices = Vec::new();
            let branch_disabled = match &selected_proj {
                Some(TasksProjectChoice::NoProject) => {
                    b_labels.push("Conversations folder (no worktree)".to_owned());
                    b_choices.push(WorkspaceBranchChoice::NoWorktree);
                    true
                }
                Some(TasksProjectChoice::Project(pid)) => {
                    b_labels.push("New worktree (from base)".to_owned());
                    b_choices.push(WorkspaceBranchChoice::NewWorktree);
                    if state.workspace_in_place {
                        b_labels.push("Project checkout (in place)".to_owned());
                        b_choices.push(WorkspaceBranchChoice::InPlace);
                    }
                    for ws in state
                        .workspaces
                        .iter()
                        .filter(|w| &w.project_id == pid && !w.archived)
                    {
                        b_labels.push(format!("Existing: {}", workspace_branch_label(ws)));
                        b_choices.push(WorkspaceBranchChoice::ExistingWorkspace(ws.id.clone()));
                    }
                    false
                }
                None => {
                    b_labels.push("New worktree (from base)".to_owned());
                    b_choices.push(WorkspaceBranchChoice::NewWorktree);
                    true
                }
            };
            self.tasks.ws_selected_project = selected_proj;
            (labels, choices, (branch_disabled, b_labels), b_choices)
        };

        if self.tasks.ws_project_sig != ws_proj_labels {
            self.tasks.ws_project_sig = ws_proj_labels.clone();
            self.tasks.ws_project_choices = ws_proj_choices.clone();
            let selected_idx = self
                .tasks
                .ws_selected_project
                .as_ref()
                .and_then(|c| ws_proj_choices.iter().position(|item| item == c))
                .or_else(|| (!ws_proj_choices.is_empty()).then_some(0));
            let select = cx.new(|cx| {
                SelectView::new(ws_proj_labels, cx)
                    .label("Project")
                    .placeholder("Add a project first")
                    .empty_text("No projects yet")
                    .selected(selected_idx)
            });
            self.tasks.ws_project_sub = subscribe_ws_project(&select, cx);
            self.tasks.ws_project_select = select;
        }

        if self.tasks.ws_branch_sig != branch_sig {
            self.tasks.ws_branch_sig = branch_sig.clone();
            self.tasks.ws_branch_choices = branch_choices.clone();
            if !branch_choices.contains(&self.tasks.ws_selected_branch) {
                self.tasks.ws_selected_branch = branch_choices
                    .first()
                    .cloned()
                    .unwrap_or(WorkspaceBranchChoice::NewWorktree);
            }
            let selected_idx = branch_choices
                .iter()
                .position(|c| c == &self.tasks.ws_selected_branch);
            let disabled = branch_sig.0;
            let select = cx.new(|cx| {
                SelectView::new(branch_sig.1, cx)
                    .label("Branch mode")
                    .disabled(disabled)
                    .selected(selected_idx)
            });
            self.tasks.ws_branch_sub = subscribe_ws_branch(&select, cx);
            self.tasks.ws_branch_select = select;
        }

        // 2. Bot Teams placement bar options (teams, team projects, bots).
        let (team_labels, team_ids, proj_labels, proj_choices, bot_labels, bot_choices, connected) = {
            let state = self.store.read(cx).state();
            let teams = state.teams.as_deref().unwrap_or(&[]);
            let t_labels: Vec<String> = teams.iter().map(|t| t.team.name.clone()).collect();
            let t_ids: Vec<String> = teams.iter().map(|t| t.team.id.clone()).collect();
            let active_team_id = self
                .tasks
                .selected_team_id
                .clone()
                .filter(|id| t_ids.contains(id))
                .or_else(|| t_ids.first().cloned());
            self.tasks.selected_team_id = active_team_id.clone();

            let active_team = active_team_id
                .as_deref()
                .and_then(|id| teams.iter().find(|t| t.team.id == id));

            let mut p_labels = vec!["No team project".to_owned()];
            let mut p_choices = vec![None];
            let mut a_labels = vec!["Unassigned".to_owned()];
            let mut a_choices = vec![None];
            if let Some(record) = active_team {
                for entry in &record.projects {
                    p_labels.push(entry.project.name.clone());
                    p_choices.push(Some(entry.project.id.clone()));
                }
                for bot in &record.bots {
                    a_labels.push(bot.name.clone());
                    a_choices.push(Some(bot.id.clone()));
                }
            }
            if let Some(chosen_proj) = &self.tasks.selected_team_project
                && !p_choices.iter().any(|c| c.as_ref() == Some(chosen_proj))
            {
                self.tasks.selected_team_project = None;
            }
            if let Some(chosen_bot) = &self.tasks.selected_bot
                && !a_choices.iter().any(|c| c.as_ref() == Some(chosen_bot))
            {
                self.tasks.selected_bot = None;
            }
            (
                t_labels,
                t_ids,
                p_labels,
                p_choices,
                a_labels,
                a_choices,
                state.connection.is_connected(),
            )
        };

        if self.tasks.bot_team_sig != team_ids {
            self.tasks.bot_team_sig = team_ids.clone();
            self.tasks.bot_team_ids = team_ids.clone();
            let selected_idx = self
                .tasks
                .selected_team_id
                .as_ref()
                .and_then(|id| team_ids.iter().position(|item| item == id));
            let select = cx.new(|cx| {
                SelectView::new(team_labels, cx)
                    .label("Team")
                    .placeholder("Create a team first")
                    .empty_text("No Bot Teams yet")
                    .selected(selected_idx)
            });
            self.tasks.bot_team_sub = subscribe_bot_team(&select, cx);
            self.tasks.bot_team_select = select;
        }

        if self.tasks.bot_project_sig != proj_labels {
            self.tasks.bot_project_sig = proj_labels.clone();
            self.tasks.bot_project_choices = proj_choices.clone();
            let selected_idx = proj_choices
                .iter()
                .position(|c| c == &self.tasks.selected_team_project)
                .or(Some(0));
            let disabled = self.tasks.selected_team_id.is_none();
            let select = cx.new(|cx| {
                SelectView::new(proj_labels, cx)
                    .label("Team project")
                    .disabled(disabled)
                    .selected(selected_idx)
            });
            self.tasks.bot_project_sub = subscribe_bot_project(&select, cx);
            self.tasks.bot_project_select = select;
        }

        if self.tasks.bot_assignee_sig != bot_labels {
            self.tasks.bot_assignee_sig = bot_labels.clone();
            self.tasks.bot_assignee_choices = bot_choices.clone();
            let selected_idx = bot_choices
                .iter()
                .position(|c| c == &self.tasks.selected_bot)
                .or(Some(0));
            let disabled = self.tasks.selected_team_id.is_none();
            let select = cx.new(|cx| {
                SelectView::new(bot_labels, cx)
                    .label("Bot")
                    .disabled(disabled)
                    .selected(selected_idx)
            });
            self.tasks.bot_assignee_sub = subscribe_bot_assignee(&select, cx);
            self.tasks.bot_assignee_select = select;
        }

        let bot_reason = if !connected {
            Some(SharedString::from(NOT_CONNECTED_BOT_TASK))
        } else if self.tasks.selected_team_id.is_none() {
            Some(SharedString::from(NO_TEAMS_YET))
        } else if self.tasks.bot_submitting {
            Some(SharedString::from("Creating Bot Team task..."))
        } else {
            None
        };
        let busy = self.tasks.bot_submitting;
        self.tasks.bot_composer.update(cx, |composer, cx| {
            composer.set_host_confirmed(connected, cx);
            composer.set_busy(busy, cx);
            composer.set_send_unavailable(bot_reason, cx);
        });
    }

    /// Sends from the Workspaces composer on the Tasks page: creates a workspace if needed, then starts a session.
    pub(super) fn start_from_tasks(
        &mut self,
        prompt: &str,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(project_choice) = self.tasks.ws_selected_project.clone() else {
            return refuse_send(prompt, &composer, "Add a project first.".to_owned(), cx);
        };
        let (kind, permission_mode) = match self.chosen_start(&composer, cx) {
            Ok(pick) => pick,
            Err(why) => return refuse_send(prompt, &composer, why, cx),
        };
        let chat = self.start_mode(TASKS_START, cx) == StartMode::Chat;
        self.start_pending = Some(StartingSession {
            workspace: TASKS_START.to_owned(),
            kind_name: kind.name,
        });
        let options = self.chosen_options(&composer, cx);
        let grid = self.start_grid(cx);
        let offers = {
            let state = self.store.read(cx).state();
            NameOffers {
                unique_name: state.workspace_unique_name,
                rename: state.workspace_rename,
            }
        };
        let branch_choice = self.tasks.ws_selected_branch.clone();
        let workspace_in_place = self.store.read(cx).state().workspace_in_place;
        let prompt = prompt.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = match project_choice {
                TasksProjectChoice::NoProject => {
                    let params =
                        no_project_start_params(&kind.id, &prompt, permission_mode, options, grid);
                    service.start_session(params, chat).await
                }
                TasksProjectChoice::Project(project_id) => {
                    let workspace_res: Result<String, Refusal> = match branch_choice {
                        WorkspaceBranchChoice::ExistingWorkspace(ws_id) => Ok(ws_id),
                        WorkspaceBranchChoice::InPlace if workspace_in_place => {
                            let details = WorkspaceDetails {
                                in_place: true,
                                ..WorkspaceDetails::default()
                            };
                            create_for_start(
                                &service,
                                create_params(&project_id, &prompt, &details, offers),
                                true,
                            )
                            .await
                            .map(|ws| ws.id)
                        }
                        WorkspaceBranchChoice::NewWorktree
                        | WorkspaceBranchChoice::InPlace
                        | WorkspaceBranchChoice::NoWorktree => {
                            let details = WorkspaceDetails::default();
                            create_for_start(
                                &service,
                                create_params(&project_id, &prompt, &details, offers),
                                true,
                            )
                            .await
                            .map(|ws| ws.id)
                        }
                    };
                    match workspace_res {
                        Ok(workspace_id) => {
                            let params = home_start_params(
                                &workspace_id,
                                &kind.id,
                                &prompt,
                                permission_mode,
                                options,
                                grid,
                            );
                            service.start_session(params, chat).await
                        }
                        Err(refusal) => Err(refusal),
                    }
                }
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_start(&prompt, composer, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Sends from the Bot Teams composer on the Tasks page (`task.create` + optional `task.start`).
    pub(super) fn start_bot_task_from_tasks(
        &mut self,
        prompt: &str,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return refuse_send(prompt, &composer, NOT_CONNECTED_BOT_TASK.to_owned(), cx);
        };
        let Some(team) = self.tasks.selected_team_id.clone() else {
            return refuse_send(prompt, &composer, NO_TEAMS_YET.to_owned(), cx);
        };
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return refuse_send(
                prompt,
                &composer,
                "Write a task title before sending.".to_owned(),
                cx,
            );
        }
        let (title, body) = split_task_prompt(trimmed);
        let params = TaskCreateParams {
            team,
            title,
            body,
            bot: self.tasks.selected_bot.clone(),
            project: self.tasks.selected_team_project.clone(),
            origin: Some(TaskOrigin::Cli),
        };
        let start_now = self.tasks.bot_start_now;
        self.tasks.bot_submitting = true;
        self.tasks.bot_composer_notice = None;
        let prompt_saved = prompt.to_owned();
        composer.update(cx, |composer, cx| composer.set_error(None, cx));
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let created = service.create_task(params).await;
            let outcome: Result<(Task, bool, Option<Refusal>), Refusal> = match created {
                Ok(task) => {
                    if start_now {
                        match service.start_task(task.id.clone()).await {
                            Ok(started) => Ok((started, true, None)),
                            Err(refusal) => Ok((task, false, Some(refusal))),
                        }
                    } else {
                        Ok((task, false, None))
                    }
                }
                Err(refusal) => Err(refusal),
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.tasks.bot_submitting = false;
                match outcome {
                    Ok((task, started, None)) => {
                        shell.tasks.selected_task_key = Some(format!("team:{}", task.id));
                        shell.tasks.bot_composer_notice = Some(if started {
                            format!("Created and started \"{}\".", task.title)
                        } else {
                            format!("Added \"{}\" to To do.", task.title)
                        });
                        shell.refresh_tasks_data(cx);
                    }
                    Ok((task, false, Some(refusal))) => {
                        shell.tasks.selected_task_key = Some(format!("team:{}", task.id));
                        shell.tasks.bot_composer_notice = Some(format!(
                            "Task created, but starting failed: {}",
                            refusal.sentence()
                        ));
                        shell.refresh_tasks_data(cx);
                    }
                    Ok((_task, true, Some(_))) => {}
                    Err(refusal) => {
                        composer.update(cx, |composer, cx| {
                            composer.set_draft(&prompt_saved, cx);
                            composer.set_error(Some(refusal.sentence().into()), cx);
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn set_tasks_mode(&mut self, mode: TasksCreateMode, cx: &mut Context<Self>) {
        if self.tasks.mode != mode {
            self.tasks.mode = mode;
            cx.notify();
        }
    }

    pub(super) fn set_tasks_source_filter(
        &mut self,
        filter: TaskSourceFilter,
        cx: &mut Context<Self>,
    ) {
        if self.tasks.source_filter != filter {
            self.tasks.source_filter = filter;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(super) fn tasks_bot_composer_for_test(&self) -> &Entity<Composer> {
        &self.tasks.bot_composer
    }

    #[cfg(test)]
    pub(super) fn tasks_source_filter_for_test(&self) -> TaskSourceFilter {
        self.tasks.source_filter
    }

    pub(super) fn toggle_task_review(
        &mut self,
        approval_id: &str,
        session_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.tasks.reviewing_approval_id.as_deref() == Some(approval_id) {
            self.close_task_review(cx);
            return;
        }
        self.close_task_review(cx);
        self.tasks.reviewing_approval_id = Some(approval_id.to_owned());
        if let (Some(service), Some(sid)) = (&self.service, session_id) {
            service.watch_chat(sid);
            self.tasks.watched_session = Some(sid.to_owned());
        }
        cx.notify();
    }

    pub(super) fn navigate_to_session(&mut self, session_id: &str, cx: &mut Context<Self>) {
        self.close_task_review(cx);
        if self.model.navigation().mode != crate::model::navigation::Mode::Workspaces {
            self.model
                .restore_mode(crate::model::navigation::Mode::Workspaces);
        }
        self.model.open_page(Page::Home);
        self.open_session(session_id, cx);
        cx.notify();
    }

    pub(super) fn close_task_review(&mut self, cx: &mut Context<Self>) {
        if let (Some(service), Some(sid)) = (&self.service, self.tasks.watched_session.take()) {
            service.unwatch_chat(&sid);
        }
        if self.tasks.reviewing_approval_id.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn run_bot_task_action(
        &mut self,
        task_id: String,
        action: BotTaskAction,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            self.tasks.task_action_notice = Some(NOT_CONNECTED_BOT_TASK.to_owned());
            cx.notify();
            return;
        };
        self.tasks.task_action_notice = None;
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let res = match action {
                BotTaskAction::Start => service.start_task(task_id).await,
                BotTaskAction::Stop => service.stop_task(task_id).await,
                BotTaskAction::Done => service.finish_task(task_id).await,
                BotTaskAction::Reopen => service.reopen_task(task_id).await,
            };
            let _ = shell.update(cx, |shell, cx| {
                match res {
                    Ok(updated) => {
                        shell.tasks.task_action_notice =
                            Some(format!("{} — {}.", updated.title, updated.state.label()));
                        shell.refresh_tasks_data(cx);
                    }
                    Err(refusal) => {
                        shell.tasks.task_action_notice = Some(refusal.sentence());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// Splits a composer prompt into a short single-line title and an optional full body.
fn split_task_prompt(trimmed: &str) -> (String, Option<String>) {
    match trimmed.split_once('\n') {
        Some((first, rest)) => {
            let title = first.trim();
            if title.is_empty() {
                (trimmed.to_owned(), None)
            } else if rest.trim().is_empty() {
                (title.to_owned(), None)
            } else {
                (title.to_owned(), Some(trimmed.to_owned()))
            }
        }
        None => (trimmed.to_owned(), None),
    }
}

fn to_ui_agent_state(state: ShellAgentState) -> UiAgentState {
    match state {
        ShellAgentState::Running => UiAgentState::Running,
        ShellAgentState::Waiting => UiAgentState::Waiting,
        ShellAgentState::Idle => UiAgentState::Idle,
        ShellAgentState::Error => UiAgentState::Error,
        ShellAgentState::Unreachable => UiAgentState::Unreachable,
        ShellAgentState::Done => UiAgentState::Done,
    }
}

fn task_row_to_table_row(row: &TaskListRow) -> TableRow {
    TableRow::new(
        row.key.clone(),
        vec![
            TableCell::Text(row.title.clone().into()),
            TableCell::Text(row.source_label.clone().into()),
            TableCell::Text(row.assignee.clone().into()),
            TableCell::Status(to_ui_agent_state(row.agent_state)),
            TableCell::Numeric {
                value: row.updated_at_ms as f64,
                text: row.updated_label.clone().into(),
            },
        ],
    )
}

fn connection_text(conn: &ProviderConnection) -> (bool, String, String) {
    match conn {
        ProviderConnection::Connected { detail } => (true, "connected".to_owned(), detail.clone()),
        ProviderConnection::NotConnected { reason } => {
            (false, "not connected".to_owned(), reason.clone())
        }
        ProviderConnection::Unknown => (
            false,
            "not checked".to_owned(),
            "Connect to the MassOrca host service to check this provider.".to_owned(),
        ),
    }
}

fn empty_table_status(
    filter: TaskSourceFilter,
    query_empty: bool,
    statuses: &SourceStatuses,
) -> TableStatus {
    if !query_empty {
        return TableStatus::Empty {
            title: "No matching tasks".into(),
            explanation: Some("Try another keyword or clear the source filter.".into()),
            action: Some("Show all tasks".into()),
        };
    }
    match filter {
        TaskSourceFilter::All => TableStatus::Empty {
            title: "No open tasks yet".into(),
            explanation: Some(
                "Create a Workspace session or a Bot Team task above to see it tracked here."
                    .into(),
            ),
            action: None,
        },
        TaskSourceFilter::BotTeams => TableStatus::Empty {
            title: "No Bot Team tasks yet".into(),
            explanation: Some(
                "Switch the composer above to Bot Teams to add and assign a task.".into(),
            ),
            action: None,
        },
        TaskSourceFilter::Orchestration => TableStatus::Empty {
            title: "No orchestration runs yet".into(),
            explanation: Some(
                "Coordinator runs and dispatched run tasks appear here automatically.".into(),
            ),
            action: None,
        },
        TaskSourceFilter::GitHub => TableStatus::Empty {
            title: "GitHub issues are not browsed here yet".into(),
            explanation: Some(
                statuses
                    .github
                    .as_ref()
                    .map(|s| connection_text(s).2)
                    .unwrap_or_else(|| {
                        "Connect GitHub CLI in Settings or start a task from the composer above."
                            .to_owned()
                    })
                    .into(),
            ),
            action: None,
        },
        TaskSourceFilter::Linear => TableStatus::Empty {
            title: "Linear issues are not browsed here yet".into(),
            explanation: Some(
                statuses
                    .linear
                    .as_ref()
                    .map(|s| connection_text(s).2)
                    .unwrap_or_else(|| {
                        "Connect Linear in Marketplace when ready, or create a task above."
                            .to_owned()
                    })
                    .into(),
            ),
            action: None,
        },
        TaskSourceFilter::Jira => TableStatus::Empty {
            title: "Jira issues are not browsed here yet".into(),
            explanation: Some(
                statuses
                    .jira
                    .as_ref()
                    .map(|s| connection_text(s).2)
                    .unwrap_or_else(|| {
                        "Connect Jira in Marketplace when ready, or create a task above.".to_owned()
                    })
                    .into(),
            ),
            action: None,
        },
    }
}

/// Renders the complete Tasks page inside the Canvas.
pub(super) fn page(frame: &TasksFrame, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let p = theme.palette;

    let body = div()
        .w_full()
        .max_w(px(LAYOUT_PAGE_DEFAULT))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(SPACE_6))
        .child(header(frame, &theme))
        .child(composer_section(frame, &theme))
        .when(!frame.approvals.is_empty(), |col| {
            col.child(approvals_section(frame, &theme))
        })
        .child(open_tasks_section(frame, &theme))
        .when_some(frame.selected_row.as_ref(), |col, row| {
            col.child(selected_task_detail(frame, row, &p))
        });

    div()
        .id("tasks-page")
        .debug_selector(|| "tasks-page".to_owned())
        .size_full()
        .overflow_y_scroll()
        .p(px(SPACE_6))
        .child(body)
        .into_any_element()
}

fn header(frame: &TasksFrame, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    let shell = frame.shell.clone();
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_4))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .text_style(TYPE_HEADING)
                        .text_color(p.text.primary)
                        .child("Tasks"),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child("Start work in Workspaces or Bot Teams, review pending approvals, and track open work across sources."),
                ),
        )
        .child(
            Button::new(
                "tasks-refresh",
                if frame.loading {
                    "Refreshing..."
                } else {
                    "Refresh"
                },
            )
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Compact)
            .leading_icon(IconName::RefreshCw)
            .disabled(!frame.connected || frame.loading)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |shell, cx| shell.refresh_tasks_data(cx));
            }),
        )
}

fn composer_section(frame: &TasksFrame, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    let shell = frame.shell.clone();
    let target_switch = SegmentedControl::new(
        "tasks-target-switch",
        "tasks-target-switch-group",
        vec![
            Segment::icon_text(IconName::Layers, "Workspaces"),
            Segment::icon_text(IconName::Bot, "Bot Teams"),
        ],
    )
    .selected(usize::from(frame.mode == TasksCreateMode::BotTeams))
    .size(SegmentedSize::Default)
    .on_change(move |index, _, cx| {
        let mode = if index == 0 {
            TasksCreateMode::Workspaces
        } else {
            TasksCreateMode::BotTeams
        };
        let _ = shell.update(cx, |shell, cx| shell.set_tasks_mode(mode, cx));
    });

    let (placement, composer) = match frame.mode {
        TasksCreateMode::Workspaces => {
            let host = readonly_pill(
                "tasks-ws-host",
                IconName::Server,
                LOCAL_HOST.to_owned(),
                true,
                theme,
            )
            .track_focus(&frame.ws_host_focus);
            let project = div()
                .flex_1()
                .min_w_0()
                .child(frame.ws_project_select.clone());
            let branch = div()
                .flex_1()
                .min_w_0()
                .child(frame.ws_branch_select.clone());
            (
                placement_card(host, project, branch, theme).into_any_element(),
                frame.ws_composer.clone(),
            )
        }
        TasksCreateMode::BotTeams => {
            let team = div()
                .flex_1()
                .min_w_0()
                .child(frame.bot_team_select.clone());
            let project = div()
                .flex_1()
                .min_w_0()
                .child(frame.bot_project_select.clone());
            let bot = div()
                .flex_1()
                .min_w_0()
                .child(frame.bot_assignee_select.clone());
            (
                placement_card(team, project, bot, theme).into_any_element(),
                frame.bot_composer.clone(),
            )
        }
    };

    div()
        .id("tasks-composer-section")
        .debug_selector(|| "tasks-composer-section".to_owned())
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .mx_auto()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_3))
                .child(target_switch)
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(match frame.mode {
                            TasksCreateMode::Workspaces => "Launch a workspace session",
                            TasksCreateMode::BotTeams => "Create a card on the Bot Team board",
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(placement)
                .child(composer),
        )
        .when_some(
            (frame.mode == TasksCreateMode::BotTeams)
                .then_some(frame.bot_composer_notice.clone())
                .flatten(),
            |col, notice| {
                col.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(notice),
                )
            },
        )
}

fn approvals_section(frame: &TasksFrame, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    let count = frame.approvals.len() as u32;
    let mut section = div()
        .id("tasks-approvals-section")
        .debug_selector(|| "tasks-approvals-section".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_TITLE_SM)
                                .text_color(p.text.primary)
                                .child("Needs your approval"),
                        )
                        .child(Badge::count(count).tone(BadgeTone::Warning)),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child("Waiting sessions stay listed regardless of age until they resume or exit."),
                ),
        );

    for (idx, item) in frame.approvals.iter().enumerate() {
        let is_reviewing = frame.reviewing_id.as_deref() == Some(item.id.as_str());
        section = section.child(approval_item_card(frame, idx, item, is_reviewing, theme));
    }

    section
}

fn approval_item_card(
    frame: &TasksFrame,
    idx: usize,
    item: &ApprovalItem,
    is_reviewing: bool,
    theme: &Theme,
) -> impl IntoElement {
    let p = theme.palette;
    let shell_review = frame.shell.clone();
    let shell_open = frame.shell.clone();
    let item_id = item.id.clone();
    let session_id = item.session_id.clone();
    let team_id = item.team_id;

    let mut card = div()
        .id(("tasks-approval-card", idx))
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .p(px(SPACE_4))
        .rounded(px(RADIUS_LG))
        .bg(p.agent.waiting_bg)
        .border_1()
        .border_color(p.agent.waiting)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_3))
                        .flex_1()
                        .min_w_0()
                        .child(
                            AgentStatus::new(UiAgentState::Waiting).size(AgentStatusSize::Medium),
                        )
                        .when_some(item.agent, |row, agent| {
                            row.child(AgentIcon::new(agent_kind(agent)).size(AgentIconSize::Small))
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_1))
                                .min_w_0()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .text_style(TYPE_BODY_STRONG)
                                                .text_color(p.text.primary)
                                                .truncate()
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            Badge::tag(item.origin.badge_label())
                                                .tone(BadgeTone::Warning),
                                        )
                                        .when(
                                            matches!(
                                                item.host_reach,
                                                HostReach::Unreachable { .. }
                                            ),
                                            |row| {
                                                row.child(
                                                    Badge::text("Host unreachable")
                                                        .tone(BadgeTone::Danger),
                                                )
                                            },
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .text_style(TYPE_BODY_SM)
                                        .text_color(p.text.secondary)
                                        .child(item.detail.clone())
                                        .when(!item.age_label.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .text_style(TYPE_CAPTION)
                                                    .text_color(p.text.tertiary)
                                                    .child(format!("· {}", item.age_label)),
                                            )
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            Button::new(
                                format!("tasks-approval-review-{idx}"),
                                if is_reviewing {
                                    "Hide review"
                                } else {
                                    "Review"
                                },
                            )
                            .variant(if is_reviewing {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Secondary
                            })
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                let sid = session_id.clone();
                                let aid = item_id.clone();
                                let _ = shell_review.update(cx, |shell, cx| {
                                    shell.toggle_task_review(&aid, sid.as_deref(), cx);
                                });
                            }),
                        )
                        .when(item.session_id.is_some() || team_id.is_some(), |row| {
                            let target_session = item.session_id.clone();
                            let open_label = if target_session.is_some() {
                                "Go to session"
                            } else {
                                "Open board"
                            };
                            row.child(
                                Button::new(format!("tasks-approval-open-{idx}"), open_label)
                                    .variant(ButtonVariant::Ghost)
                                    .size(ButtonSize::Compact)
                                    .trailing_icon(IconName::ArrowRight)
                                    .on_click(move |_, cx| {
                                        let _ = shell_open.update(cx, |shell, cx| {
                                            if let Some(sid) = target_session.as_deref() {
                                                shell.navigate_to_session(sid, cx);
                                            } else if let Some(tid) = team_id {
                                                shell
                                                    .model
                                                    .open_team_page(TeamPage::Board(TeamId(tid)));
                                                cx.notify();
                                            }
                                        });
                                    }),
                            )
                        }),
                ),
        );

    if is_reviewing {
        card = card.child(approval_review_drawer(frame, idx, item, theme));
    }

    card
}

fn approval_review_drawer(
    frame: &TasksFrame,
    idx: usize,
    item: &ApprovalItem,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let shell_close = frame.shell.clone();

    if let (Some(pending), Some(sid)) = (&item.pending_request, &item.session_id) {
        let approval_row = to_approval_row(pending);
        let card_id: SharedString = format!("tasks-review-approval-{idx}").into();
        let host_unreachable: Option<SharedString> =
            matches!(item.host_reach, HostReach::Unreachable { .. }).then(|| {
                SharedString::from("Host unreachable — answer will wait until connection returns.")
            });
        let shell_action = frame.shell.clone();
        let session_id = sid.clone();
        let on_action = std::rc::Rc::new(
            move |action: TranscriptAction, _: &mut Window, cx: &mut App| {
                let sid = session_id.clone();
                let _ = shell_action.update(cx, |shell, cx| {
                    shell.answer_transcript(&sid, action, cx);
                });
            },
        );

        div()
            .id(("tasks-review-drawer", idx))
            .debug_selector(move || format!("tasks-review-drawer-{idx}"))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.raised)
            .border_1()
            .border_color(p.border.subtle)
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(approval_card(
                &card_id,
                &approval_row,
                host_unreachable.as_ref(),
                Some(on_action),
                p,
            ))
            .child(
                div().flex().justify_end().child(
                    Button::new(("tasks-review-close", idx), "Close")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .on_click(move |_, cx| {
                            let _ = shell_close.update(cx, |shell, cx| {
                                shell.close_task_review(cx);
                            });
                        }),
                ),
            )
            .into_any_element()
    } else {
        let shell_jump = frame.shell.clone();
        let target_sid = item.session_id.clone();
        let target_tid = item.team_id;
        div()
            .id(("tasks-review-drawer", idx))
            .debug_selector(move || format!("tasks-review-drawer-{idx}"))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.raised)
            .border_1()
            .border_color(p.border.subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_3))
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child("This run is waiting for interactive input inside its session."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .when(target_sid.is_some() || target_tid.is_some(), |row| {
                        row.child(
                            Button::new(("tasks-review-go", idx), "Go to session")
                                .variant(ButtonVariant::Primary)
                                .size(ButtonSize::Compact)
                                .on_click(move |_, cx| {
                                    let _ = shell_jump.update(cx, |shell, cx| {
                                        if let Some(sid) = target_sid.as_deref() {
                                            shell.navigate_to_session(sid, cx);
                                        } else if let Some(tid) = target_tid {
                                            shell
                                                .model
                                                .open_team_page(TeamPage::Board(TeamId(tid)));
                                            cx.notify();
                                        }
                                    });
                                }),
                        )
                    })
                    .child(
                        Button::new(("tasks-review-close", idx), "Close")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .on_click(move |_, cx| {
                                let _ = shell_close.update(cx, |shell, cx| {
                                    shell.close_task_review(cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn to_approval_row(pending: &PendingChatApproval) -> ApprovalRow {
    let a = &pending.approval;
    let title = if a.tool == "Bash" {
        "Run command?".to_owned()
    } else {
        format!("Allow {}?", a.tool)
    };
    let suggestions = a
        .suggestions
        .iter()
        .flat_map(|suggestion| {
            let place = match suggestion.destination.as_str() {
                "session" => "for this session".to_owned(),
                "localSettings" => "in this project's local settings".to_owned(),
                other => format!("in {other}"),
            };
            suggestion
                .rules
                .iter()
                .map(move |rule| SharedString::from(format!("{rule} {place}")))
        })
        .collect();
    let state = match a.state {
        WireApprovalState::Pending => UiApprovalState::Pending,
        WireApprovalState::Allowed => UiApprovalState::Allowed,
        WireApprovalState::Denied => UiApprovalState::Denied,
        WireApprovalState::Cancelled | WireApprovalState::Unknown => UiApprovalState::Cancelled,
    };
    ApprovalRow {
        request_id: a.request_id.clone().into(),
        title: title.into(),
        input: a.input_summary.clone().into(),
        truncated: a.truncated,
        state,
        can_always: a.can_always,
        suggestions,
    }
}

fn open_tasks_section(frame: &TasksFrame, theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    let mut section = div()
        .id("tasks-open-section")
        .debug_selector(|| "tasks-open-section".to_owned())
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_3))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_TITLE_SM)
                                .text_color(p.text.primary)
                                .child("Open tasks"),
                        )
                        .child(Badge::count(frame.filtered_count as u32).tone(BadgeTone::Neutral)),
                )
                .child(div().w(px(320.0)).child(frame.search_field.clone())),
        )
        .child(source_picker_bar(frame, &p));

    if let Some(error) = &frame.rpc_error {
        let shell_retry = frame.shell.clone();
        section = section.child(
            Banner::new(
                "tasks-rpc-error",
                BannerVariant::Warning,
                "Could not refresh all task sources.",
            )
            .detail(error.clone())
            .action(
                Button::new("tasks-banner-retry", "Retry")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = shell_retry.update(cx, |shell, cx| shell.refresh_tasks_data(cx));
                    }),
            ),
        );
    }

    if let Some(conn) = selected_external_connection(frame.source_filter, &frame.source_statuses) {
        section = section.child(external_source_banner(frame, conn));
    }

    if frame.total_count == 0
        && !frame.loading
        && frame.rpc_error.is_none()
        && matches!(frame.source_filter, TaskSourceFilter::All)
    {
        section = section.child(
            EmptyState::new("tasks-empty-all", "No open tasks yet")
                .variant(EmptyStateVariant::Compact)
                .icon(IconName::ListChecks)
                .explanation("Start a Workspace session or create a Bot Team task above, or switch sources to check GitHub, Linear, and Jira."),
        );
    } else {
        section = section.child(
            div()
                .w_full()
                .h(px(TABLE_HEIGHT))
                .rounded(px(RADIUS_MD))
                .border_1()
                .border_color(p.border.subtle)
                .overflow_hidden()
                .child(frame.table.clone()),
        );
    }

    section
}

fn source_picker_bar(frame: &TasksFrame, p: &Palette) -> impl IntoElement {
    let mut bar = div()
        .id("tasks-source-picker")
        .debug_selector(|| "tasks-source-picker".to_owned())
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2));

    for (idx, filter) in TaskSourceFilter::ALL.into_iter().enumerate() {
        let active = frame.source_filter == filter;
        let count = frame.source_counts[idx];
        let label = match filter {
            TaskSourceFilter::All
            | TaskSourceFilter::BotTeams
            | TaskSourceFilter::Orchestration => {
                if count > 0 {
                    format!("{} ({count})", filter.label())
                } else {
                    filter.label().to_owned()
                }
            }
            TaskSourceFilter::GitHub => {
                if frame
                    .source_statuses
                    .github
                    .as_ref()
                    .is_some_and(|c| matches!(c, ProviderConnection::Connected { .. }))
                {
                    "GitHub · Connected".to_owned()
                } else {
                    "GitHub".to_owned()
                }
            }
            TaskSourceFilter::Linear => {
                if frame
                    .source_statuses
                    .linear
                    .as_ref()
                    .is_some_and(|c| matches!(c, ProviderConnection::Connected { .. }))
                {
                    "Linear · Connected".to_owned()
                } else {
                    "Linear".to_owned()
                }
            }
            TaskSourceFilter::Jira => {
                if frame
                    .source_statuses
                    .jira
                    .as_ref()
                    .is_some_and(|c| matches!(c, ProviderConnection::Connected { .. }))
                {
                    "Jira · Connected".to_owned()
                } else {
                    "Jira".to_owned()
                }
            }
        };
        let shell = frame.shell.clone();
        bar = bar.child(
            Button::new(format!("tasks-source-{idx}"), label)
                .variant(if active {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                })
                .size(ButtonSize::Compact)
                .selected(active)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.set_tasks_source_filter(filter, cx));
                }),
        );
    }

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_3))
        .pb(px(SPACE_1))
        .border_b_1()
        .border_color(p.border.subtle)
        .child(bar)
}

fn selected_external_connection(
    filter: TaskSourceFilter,
    statuses: &SourceStatuses,
) -> Option<(TaskSourceFilter, Option<&ProviderConnection>)> {
    match filter {
        TaskSourceFilter::GitHub => Some((filter, statuses.github.as_ref())),
        TaskSourceFilter::Linear => Some((filter, statuses.linear.as_ref())),
        TaskSourceFilter::Jira => Some((filter, statuses.jira.as_ref())),
        TaskSourceFilter::All | TaskSourceFilter::BotTeams | TaskSourceFilter::Orchestration => {
            None
        }
    }
}

fn external_source_banner(
    frame: &TasksFrame,
    (filter, connection): (TaskSourceFilter, Option<&ProviderConnection>),
) -> impl IntoElement {
    let (variant, message, detail) = match connection {
        Some(conn) => {
            let (is_connected, summary, msg_detail) = connection_text(conn);
            if is_connected {
                (
                    BannerVariant::Info,
                    format!("{} is {summary}", filter.label()),
                    format!(
                        "{msg_detail} Issue browsing for {} is not available in this desktop build yet; start a Workspace session or Bot Team task above.",
                        filter.label()
                    ),
                )
            } else {
                (
                    BannerVariant::Warning,
                    format!("{}: {summary}", filter.label()),
                    msg_detail,
                )
            }
        }
        None => (
            BannerVariant::Info,
            format!("{} issue sync is not configured", filter.label()),
            match filter {
                TaskSourceFilter::GitHub => {
                    "Install and sign in to GitHub CLI (gh) on the host to verify repository access."
                        .to_owned()
                }
                TaskSourceFilter::Linear | TaskSourceFilter::Jira => format!(
                    "Connect {} in Marketplace when an integration is installed, or create a Bot Team task above.",
                    filter.label()
                ),
                _ => String::new(),
            },
        ),
    };

    let shell = frame.shell.clone();
    let action_btn = match filter {
        TaskSourceFilter::GitHub => Button::new("tasks-source-settings", "Open Settings")
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Compact)
            .leading_icon(IconName::Settings)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |shell, cx| shell.open_general_settings(cx));
            }),
        _ => Button::new("tasks-source-marketplace", "Open Marketplace")
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Compact)
            .leading_icon(IconName::Plug)
            .on_click(move |_, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.open_marketplace(MarketplacePage::Discover, cx);
                });
            }),
    };

    Banner::new("tasks-external-source-banner", variant, message)
        .detail(detail)
        .action(action_btn)
}

fn selected_task_detail(frame: &TasksFrame, row: &TaskListRow, p: &Palette) -> impl IntoElement {
    let mut actions = div().flex().flex_wrap().items_center().gap(px(SPACE_2));

    match &row.source {
        TaskSourceKind::BotTeam { .. } => {
            if let Some(task_id) = row.raw_task_id.clone() {
                if row.can_start {
                    let tid = task_id.clone();
                    let shell_start = frame.shell.clone();
                    actions = actions.child(
                        Button::new("tasks-row-start", "Start")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::Play)
                            .disabled(!frame.connected)
                            .on_click(move |_, cx| {
                                let id = tid.clone();
                                let _ = shell_start.update(cx, |shell, cx| {
                                    shell.run_bot_task_action(id, BotTaskAction::Start, cx);
                                });
                            }),
                    );
                }
                if row.can_stop {
                    let tid = task_id.clone();
                    let shell_stop = frame.shell.clone();
                    actions = actions.child(
                        Button::new("tasks-row-stop", "Stop")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::Square)
                            .disabled(!frame.connected)
                            .on_click(move |_, cx| {
                                let id = tid.clone();
                                let _ = shell_stop.update(cx, |shell, cx| {
                                    shell.run_bot_task_action(id, BotTaskAction::Stop, cx);
                                });
                            }),
                    );
                }
                if row.can_finish {
                    let tid = task_id.clone();
                    let shell_done = frame.shell.clone();
                    actions = actions.child(
                        Button::new("tasks-row-done", "Mark done")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::Check)
                            .disabled(!frame.connected)
                            .on_click(move |_, cx| {
                                let id = tid.clone();
                                let _ = shell_done.update(cx, |shell, cx| {
                                    shell.run_bot_task_action(id, BotTaskAction::Done, cx);
                                });
                            }),
                    );
                }
                if row.can_reopen {
                    let tid = task_id.clone();
                    let shell_reopen = frame.shell.clone();
                    actions = actions.child(
                        Button::new("tasks-row-reopen", "Reopen")
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Compact)
                            .leading_icon(IconName::RotateCcw)
                            .disabled(!frame.connected)
                            .on_click(move |_, cx| {
                                let id = tid.clone();
                                let _ = shell_reopen.update(cx, |shell, cx| {
                                    shell.run_bot_task_action(id, BotTaskAction::Reopen, cx);
                                });
                            }),
                    );
                }
            }
            if let Some(sid) = row.session_id.clone() {
                let shell_open = frame.shell.clone();
                actions = actions.child(
                    Button::new("tasks-row-session", "Go to session")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .trailing_icon(IconName::ArrowRight)
                        .on_click(move |_, cx| {
                            let _ = shell_open
                                .update(cx, |shell, cx| shell.navigate_to_session(&sid, cx));
                        }),
                );
            }
            if let Some(tid) = frame.selected_team_ui_id {
                let shell_board = frame.shell.clone();
                actions = actions.child(
                    Button::new("tasks-row-board", "Open board")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .leading_icon(IconName::Kanban)
                        .on_click(move |_, cx| {
                            let _ = shell_board.update(cx, |shell, cx| {
                                shell.model.open_team_page(TeamPage::Board(TeamId(tid)));
                                cx.notify();
                            });
                        }),
                );
            }

            div()
                .id("tasks-selected-detail")
                .p(px(SPACE_4))
                .rounded(px(RADIUS_LG))
                .bg(p.surface.raised)
                .border_1()
                .border_color(p.border.subtle)
                .flex()
                .flex_col()
                .gap(px(SPACE_3))
                .child(detail_header(row, p, actions))
                .when(!row.body.trim().is_empty(), |col| {
                    col.child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child(row.body.clone()),
                    )
                })
                .when_some(row.error.clone(), |col, err| {
                    col.child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.status.danger_fg)
                            .child(err),
                    )
                })
                .when_some(frame.task_action_notice.clone(), |col, notice| {
                    col.child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(notice),
                    )
                })
                .into_any_element()
        }
        TaskSourceKind::Orchestration { run_title, .. } => div()
            .id("tasks-selected-detail")
            .p(px(SPACE_4))
            .rounded(px(RADIUS_LG))
            .bg(p.surface.raised)
            .border_1()
            .border_color(p.border.subtle)
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .child(detail_header(row, p, actions))
            .child(
                div()
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.secondary)
                    .child(format!("Run: {run_title} · {}", row.assignee)),
            )
            .when(!row.body.trim().is_empty(), |col| {
                col.child(
                    div()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.secondary)
                        .child(row.body.clone()),
                )
            })
            .into_any_element(),
    }
}

fn detail_header(row: &TaskListRow, p: &Palette, actions: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_4))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_style(TYPE_BODY_STRONG)
                                .text_color(p.text.primary)
                                .child(row.title.clone()),
                        )
                        .child(Badge::tag(row.source_label.clone()).tone(BadgeTone::Info))
                        .child(Badge::text(row.status_label.clone()).tone(BadgeTone::Neutral)),
                )
                .child(
                    div()
                        .text_style(TYPE_LABEL)
                        .text_color(p.text.tertiary)
                        .child(format!(
                            "{} · {} · {}",
                            row.reference, row.assignee, row.updated_label
                        )),
                ),
        )
        .child(actions)
}
