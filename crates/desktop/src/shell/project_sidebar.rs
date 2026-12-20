//! The Project sidebar (D-SH-04): its icon tabs and the body of the open tab. The Source control tab
//! is the panel of the selected workspace's changes, commit box and history (screen D-DF-02).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, Context, Div, IntoElement, SharedString, WeakEntity, div, prelude::*, px,
};
use massorca_protocol::methods::git::diff::DiffTarget;
use massorca_protocol::methods::projects::{Project, ProjectKind};
use massorca_protocol::methods::terminals::{ExitReason, TerminalState};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::banner::{Banner, BannerVariant};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::error_state::ErrorState;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::list_row::{ListRow, RowLeading};
use massorca_ui::components::project_sidebar_tabs::{ProjectSidebarTabs, core_tabs};
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::tokens::{
    SPACE_1, SPACE_2, SPACE_3, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_MONO_SM,
    TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

use super::Shell;
use super::sessions_tab::{project_sessions, sessions_tab};
use super::source_control::{FilesTarget, OpenFile, ProjectTab};
use crate::model::shell::{AgentState, SessionRow};
use crate::model::source_control::{ChangeRow, CommitRow, History, Panel, PanelView, panel_view};
use crate::model::source_control_flow::DiscardTarget;
use crate::model::source_control_sync::{SyncAction, SyncTone};

/// The Project sidebar's body under its header: the tab strip, then the open tab.
pub(super) fn project_body(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let tab = shell.source_control.tab;
    let select = handle.clone();
    let tabs = ProjectSidebarTabs::new(
        "project-tabs",
        core_tabs(changed_files(shell, cx), failing_checks(shell, cx)),
    )
    .selected(tab.index())
    .on_select(move |index, _, cx| {
        if let Some(tab) = ProjectTab::at(index) {
            let _ = select.update(cx, |shell, cx| shell.select_project_tab(tab, cx));
        }
    });
    let content = match tab {
        ProjectTab::Files => files_tab(shell, handle, cx),
        ProjectTab::Sessions => sessions_tab(shell, handle, cx),
        ProjectTab::SourceControl => source_control(shell, handle, cx),
        ProjectTab::Checks => checks_tab(shell, handle, cx),
    };
    let base = base_branch_control(shell, handle, cx);
    let remove = remove_project_control(shell, handle, cx);
    let has_footer = base.is_some() || remove.is_some();
    let border = cx.theme().palette.border.subtle;
    let mut column = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(tabs)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(content),
        );
    if has_footer {
        column = column.child(
            div()
                .flex()
                .flex_col()
                .flex_none()
                .border_t_1()
                .border_color(border)
                .children(base)
                .children(remove),
        );
    }
    column.into_any_element()
}

/// The Remove project button under the tabs, for the active project. It is absent without
/// `projects/1` and while no project is active.
fn remove_project_control(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    cx: &App,
) -> Option<AnyElement> {
    let state = shell.store.read(cx).state();
    if !state.project_edits {
        return None;
    }
    let project_id = shell.project_sidebar_project(cx)?;
    let project = state.project(&project_id)?.id.clone();
    let handle = handle.clone();
    Some(
        div()
            .flex()
            .justify_end()
            .p(px(SPACE_2))
            .child(
                Button::new("project-remove", "Remove project")
                    .variant(ButtonVariant::DangerGhost)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ =
                            handle.update(cx, |shell, cx| shell.open_project_remove(&project, cx));
                    }),
            )
            .into_any_element(),
    )
}

/// The project's base branch, as new workspaces start from it, with the button that changes it.
/// Absent without `projects/1` and while no project is active.
fn base_branch_control(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> Option<AnyElement> {
    let state = shell.store.read(cx).state();
    if !state.project_edits {
        return None;
    }
    let project_id = shell.project_sidebar_project(cx)?;
    let project = state.project(&project_id)?;
    let (id, text) = (
        project.id.clone(),
        match &project.base_ref {
            Some(branch) => format!("Base branch: {branch}"),
            None => "Base branch: the detected default".to_owned(),
        },
    );
    let theme = *cx.theme();
    let handle = handle.clone();
    Some(
        div()
            .flex()
            .flex_wrap()
            .justify_between()
            .items_center()
            .gap(px(SPACE_2))
            .p(px(SPACE_2))
            .child(caption(text, &theme))
            .child(
                Button::new("project-base", "Change base branch")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .on_click(move |_, cx| {
                        let _ = handle.update(cx, |shell, cx| shell.open_project_base(&id, cx));
                    }),
            )
            .into_any_element(),
    )
}

/// The number of changed files, for the Source control tab's count.
fn changed_files(shell: &Shell, cx: &App) -> u32 {
    let Some(workspace) = shell.project_sidebar_workspace(cx) else {
        return 0;
    };
    match panel_view(shell.store.read(cx).state().git(&workspace)) {
        PanelView::Ready(panel) => panel.changed_paths(),
        _ => 0,
    }
}

/// The Files tab: browses and searches the active workspace or project files via `FileTreeView`.
fn files_tab(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let target = shell.project_files_target(cx);
    let Some(target) = target else {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p(px(SPACE_2))
            .child(
                EmptyState::new("project-files-empty", "Files")
                    .icon(IconName::FolderTree)
                    .explanation("Open a project or workspace to browse its files."),
            )
            .into_any_element();
    };
    let state = shell.store.read(cx).state();
    let target_label = match &target {
        FilesTarget::Workspace(id) => state
            .workspace(id)
            .map(|ws| ws.name.clone())
            .unwrap_or_else(|| id.clone()),
        FilesTarget::Project(id) => state
            .project(id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| id.clone()),
    };
    let can_list =
        shell.service.is_some() && state.connection.is_connected() && state.files_offered;
    let has_entries = !shell.source_control.files.entries.is_empty()
        || shell
            .source_control
            .files
            .search_entries
            .as_ref()
            .is_some_and(|entries| !entries.is_empty())
        || changed_files(shell, cx) > 0;

    let refresh_shell = handle.clone();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .pt(px(SPACE_2))
        .flex_none()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_OVERLINE)
                .text_color(theme.palette.text.tertiary)
                .child(target_label),
        )
        .child(
            IconButton::new("files-refresh", IconName::RefreshCw, "Refresh files")
                .size(ButtonSize::Compact)
                .disabled(!can_list)
                .on_click(move |_, cx| {
                    let _ = refresh_shell.update(cx, |shell, cx| shell.refresh_files_tab(cx));
                }),
        );

    let Some(tree) = shell
        .source_control
        .files
        .tree
        .clone()
        .filter(|_| can_list || has_entries)
    else {
        let root = shell.project_files_root(cx);
        let mut empty = EmptyState::new("project-files-unavailable", "Files")
            .icon(IconName::FolderTree)
            .explanation(if shell.service.is_none() {
                "Connect to the MassOrca service to browse files."
            } else if !state.connection.is_connected() {
                "Waiting for the MassOrca service connection."
            } else {
                "File browsing is not offered by this service."
            });
        if let Some(root) = root {
            empty = empty.action(
                Button::new("files-open-folder", "Open folder")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .leading_icon(IconName::ExternalLink)
                    .on_click(move |_, cx| cx.open_with_system(&root)),
            );
        }
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(div().p(px(SPACE_2)).child(empty))
            .into_any_element();
    };

    let mut column = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(div().flex().flex_col().flex_1().min_h_0().child(tree));
    if shell.source_control.files.truncated {
        column = column.child(div().flex_none().px(px(SPACE_2)).pb(px(SPACE_1)).child(
            Banner::new(
                "files-truncated",
                BannerVariant::Info,
                "Only the first files are listed.",
            ),
        ));
    }
    if let Some(selected_path) = shell.source_control.files.selected_file.clone() {
        let open_diff = shell.git_open_file_for_path(&selected_path, cx);
        let can_edit = shell.project_files_target(cx).is_some();
        let has_root = shell.project_files_root(cx).is_some();
        let edit_shell = handle.clone();
        let copy_shell = handle.clone();
        let open_shell = handle.clone();
        let mut actions = div().flex().flex_wrap().items_center().gap(px(SPACE_1));
        if can_edit {
            actions = actions.child(
                Button::new("files-edit", "Edit")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .leading_icon(IconName::Code)
                    .on_click(move |_, cx| {
                        let _ =
                            edit_shell.update(cx, |shell, cx| shell.edit_selected_project_file(cx));
                    }),
            );
        }
        actions = actions.child(
            Button::new("files-copy-path", "Copy path")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .leading_icon(IconName::Copy)
                .on_click(move |_, cx| {
                    let _ = copy_shell.update(cx, |shell, cx| shell.copy_selected_file_path(cx));
                }),
        );
        if has_root {
            actions = actions.child(
                Button::new("files-open-external", "Open")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .leading_icon(IconName::ExternalLink)
                    .on_click(move |_, cx| {
                        let _ = open_shell
                            .update(cx, |shell, cx| shell.open_selected_file_externally(cx));
                    }),
            );
        }
        if let Some(file) = open_diff {
            let diff_shell = handle.clone();
            actions = actions.child(
                Button::new("files-view-diff", "View diff")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .leading_icon(IconName::GitBranch)
                    .on_click(move |_, cx| {
                        let file = file.clone();
                        let _ = diff_shell.update(cx, |shell, cx| shell.open_file(file, cx));
                    }),
            );
        }
        column = column.child(
            div()
                .debug_selector(|| "files-selected-bar".to_owned())
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(SPACE_1))
                .p(px(SPACE_2))
                .border_t_1()
                .border_color(theme.palette.border.subtle)
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_MONO_SM)
                        .text_color(theme.palette.text.secondary)
                        .child(selected_path),
                )
                .child(actions),
        );
    }
    if shell.project_sidebar_workspace(cx).is_none()
        && let Some(project_id) = shell.project_sidebar_project(cx)
        && let Some(worktrees_section) =
            unregistered_worktrees_section(shell, handle, &project_id, cx)
    {
        column = column.child(worktrees_section);
    }
    column.into_any_element()
}

/// Severity of one entry in the Checks tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckStatus {
    Failing,
    Warning,
    Running,
    Passing,
    Info,
}

impl CheckStatus {
    fn icon(self) -> IconName {
        match self {
            Self::Failing => IconName::OctagonAlert,
            Self::Warning => IconName::TriangleAlert,
            Self::Running => IconName::LoaderCircle,
            Self::Passing => IconName::CircleCheck,
            Self::Info => IconName::Info,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Failing => "Failed",
            Self::Warning => "Attention",
            Self::Running => "Running",
            Self::Passing => "Passing",
            Self::Info => "Info",
        }
    }

    fn badge_tone(self) -> BadgeTone {
        match self {
            Self::Failing => BadgeTone::Danger,
            Self::Warning => BadgeTone::Warning,
            Self::Running => BadgeTone::Accent,
            Self::Passing => BadgeTone::Success,
            Self::Info => BadgeTone::Neutral,
        }
    }
}

/// Action triggered when a check row is clicked.
#[derive(Clone, Debug)]
enum CheckAction {
    RetryGit,
    OpenSourceControl,
    OpenSession(String),
    OpenTerminal { workspace: String, terminal: String },
}

/// One live check row shown in the Checks tab.
struct CheckItem {
    id: String,
    title: String,
    detail: Option<String>,
    status: CheckStatus,
    action: Option<CheckAction>,
}

/// Gathers live repository, session, and terminal checks for the active project/workspace.
fn collect_checks(shell: &Shell, cx: &App) -> Vec<CheckItem> {
    let mut items = Vec::new();
    let state = shell.store.read(cx).state();

    if let Some(workspace) = shell.project_sidebar_workspace(cx) {
        if shell.service.is_some() || state.git(&workspace).is_some() {
            match panel_view(state.git(&workspace)) {
                PanelView::Loading => items.push(CheckItem {
                    id: "git-loading".into(),
                    title: "Git status".into(),
                    detail: Some("Checking repository state…".into()),
                    status: CheckStatus::Running,
                    action: Some(CheckAction::OpenSourceControl),
                }),
                PanelView::NotRepository => items.push(CheckItem {
                    id: "git-not-repo".into(),
                    title: "Not a Git repository".into(),
                    detail: Some("Source control checks need Git.".into()),
                    status: CheckStatus::Info,
                    action: Some(CheckAction::OpenSourceControl),
                }),
                PanelView::Failed { message } => items.push(CheckItem {
                    id: "git-failed".into(),
                    title: "Git status failed".into(),
                    detail: Some(message),
                    status: CheckStatus::Failing,
                    action: Some(CheckAction::RetryGit),
                }),
                PanelView::Ready(panel) => {
                    if let Some(operation) = panel.operation {
                        items.push(CheckItem {
                            id: "git-operation".into(),
                            title: operation.into(),
                            detail: Some("Resolve in terminal, then return.".into()),
                            status: CheckStatus::Failing,
                            action: Some(CheckAction::OpenSourceControl),
                        });
                    }
                    if !panel.conflicted.is_empty() {
                        let count = panel.conflicted.len();
                        items.push(CheckItem {
                            id: "git-conflicts".into(),
                            title: if count == 1 {
                                "1 merge conflict".into()
                            } else {
                                format!("{count} merge conflicts")
                            },
                            detail: Some("Open Source control to inspect conflicted files.".into()),
                            status: CheckStatus::Failing,
                            action: Some(CheckAction::OpenSourceControl),
                        });
                    }
                    if let Some(reason) = &panel.degraded {
                        items.push(CheckItem {
                            id: "git-watch-degraded".into(),
                            title: "Live file watch off".into(),
                            detail: Some(reason.clone()),
                            status: CheckStatus::Warning,
                            action: Some(CheckAction::RetryGit),
                        });
                    }
                    if panel.branch.detached {
                        items.push(CheckItem {
                            id: "git-detached".into(),
                            title: "Detached HEAD".into(),
                            detail: Some("Not currently on a branch.".into()),
                            status: CheckStatus::Warning,
                            action: Some(CheckAction::OpenSourceControl),
                        });
                    }
                    if panel.branch.upstream_gone {
                        items.push(CheckItem {
                            id: "git-upstream-gone".into(),
                            title: "Upstream branch is gone".into(),
                            detail: panel.branch.upstream.clone(),
                            status: CheckStatus::Warning,
                            action: Some(CheckAction::OpenSourceControl),
                        });
                    }
                    if panel.operation.is_none() && panel.conflicted.is_empty() {
                        let changed = panel.changed_paths();
                        let detail = if changed == 0 {
                            format!("Clean working tree on {}", panel.branch.name)
                        } else if changed == 1 {
                            format!("1 changed file on {}", panel.branch.name)
                        } else {
                            format!("{changed} changed files on {}", panel.branch.name)
                        };
                        items.push(CheckItem {
                            id: "git-healthy".into(),
                            title: "Repository status".into(),
                            detail: Some(detail),
                            status: CheckStatus::Passing,
                            action: Some(CheckAction::OpenSourceControl),
                        });
                    }
                }
            }
        }

        for terminal in state
            .terminals
            .iter()
            .filter(|terminal| terminal.workspace_id == workspace)
        {
            let name = terminal
                .title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| terminal.shell.clone());
            match terminal.state {
                TerminalState::Exited => {
                    let exit = terminal.exit.as_ref();
                    let failed = exit.is_some_and(|exit| {
                        exit.reason == ExitReason::HostLost
                            || exit.code.is_some_and(|code| code != 0)
                    });
                    if failed {
                        let detail = match exit.and_then(|exit| exit.code) {
                            Some(code) => format!("Exited with code {code}"),
                            None => "Terminal exited unexpectedly".into(),
                        };
                        items.push(CheckItem {
                            id: format!("terminal-{}", terminal.id),
                            title: name,
                            detail: Some(detail),
                            status: CheckStatus::Failing,
                            action: Some(CheckAction::OpenTerminal {
                                workspace: workspace.clone(),
                                terminal: terminal.id.clone(),
                            }),
                        });
                    }
                }
                TerminalState::Live => {
                    items.push(CheckItem {
                        id: format!("terminal-{}", terminal.id),
                        title: name,
                        detail: Some("Terminal running".into()),
                        status: CheckStatus::Running,
                        action: Some(CheckAction::OpenTerminal {
                            workspace: workspace.clone(),
                            terminal: terminal.id.clone(),
                        }),
                    });
                }
                TerminalState::Unverifiable | TerminalState::Unknown => {}
            }
        }
    }

    if let Some(sessions) = project_sessions(shell, cx) {
        let mut flat = Vec::new();
        flatten_sessions(&sessions, &mut flat);
        let mut saw_session_issue = false;
        for session in &flat {
            match session.state {
                AgentState::Error => {
                    saw_session_issue = true;
                    items.push(CheckItem {
                        id: format!("session-{}", session.id),
                        title: session.title.clone(),
                        detail: Some("Session ended with an error".into()),
                        status: CheckStatus::Failing,
                        action: Some(CheckAction::OpenSession(session.id.clone())),
                    });
                }
                AgentState::Waiting => {
                    saw_session_issue = true;
                    items.push(CheckItem {
                        id: format!("session-{}", session.id),
                        title: session.title.clone(),
                        detail: Some("Waiting for your input".into()),
                        status: CheckStatus::Warning,
                        action: Some(CheckAction::OpenSession(session.id.clone())),
                    });
                }
                AgentState::Running => {
                    saw_session_issue = true;
                    items.push(CheckItem {
                        id: format!("session-{}", session.id),
                        title: session.title.clone(),
                        detail: Some("Session running".into()),
                        status: CheckStatus::Running,
                        action: Some(CheckAction::OpenSession(session.id.clone())),
                    });
                }
                AgentState::Idle | AgentState::Done | AgentState::Unreachable => {}
            }
        }
        if !flat.is_empty() && !saw_session_issue {
            items.push(CheckItem {
                id: "sessions-healthy".into(),
                title: "Agent sessions".into(),
                detail: Some(format!("{} session(s), no errors", flat.len())),
                status: CheckStatus::Passing,
                action: None,
            });
        }
    }

    items
}

fn flatten_sessions<'a>(sessions: &'a [SessionRow], out: &mut Vec<&'a SessionRow>) {
    for session in sessions {
        if session.archived {
            continue;
        }
        out.push(session);
        flatten_sessions(&session.children, out);
    }
}

/// Number of failing checks for the Checks tab badge.
fn failing_checks(shell: &Shell, cx: &App) -> u32 {
    let count = collect_checks(shell, cx)
        .into_iter()
        .filter(|item| item.status == CheckStatus::Failing)
        .count();
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// The Checks tab: live repository, terminal and agent session checks with one-click navigation.
fn checks_tab(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let checks = collect_checks(shell, cx);
    let failing = checks
        .iter()
        .filter(|item| item.status == CheckStatus::Failing)
        .count();
    let heading_text = if failing > 0 {
        format!("{failing} failing")
    } else if checks.is_empty() {
        "Checks".to_owned()
    } else {
        "All checks healthy".to_owned()
    };
    let refresh_shell = handle.clone();
    let can_refresh = shell.service.is_some() && shell.project_sidebar_workspace(cx).is_some();
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .pt(px(SPACE_2))
        .flex_none()
        .child(
            div()
                .text_style(TYPE_OVERLINE)
                .text_color(if failing > 0 {
                    theme.palette.status.danger_fg
                } else {
                    theme.palette.text.tertiary
                })
                .child(heading_text),
        )
        .child(
            IconButton::new("checks-refresh", IconName::RefreshCw, "Refresh checks")
                .size(ButtonSize::Compact)
                .disabled(!can_refresh)
                .on_click(move |_, cx| {
                    let _ = refresh_shell.update(cx, |shell, cx| shell.retry_source_control(cx));
                }),
        );

    if checks.is_empty() {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(header)
            .child(
                div().p(px(SPACE_2)).child(
                    EmptyState::new("project-checks-empty", "Checks")
                        .icon(IconName::BadgeCheck)
                        .explanation("Open a workspace or session to view repository, session and terminal checks."),
                ),
            )
            .into_any_element();
    }

    let list = checks.into_iter().enumerate().fold(
        div().flex().flex_col().gap(px(SPACE_1)).p(px(SPACE_2)),
        |column, (index, item)| column.child(check_row(index, item, handle, &theme)),
    );
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .child(ScrollArea::new("checks-scroll").child(list)),
        )
        .into_any_element()
}

fn check_row(
    index: usize,
    item: CheckItem,
    handle: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let icon_color = match item.status {
        CheckStatus::Failing => p.status.danger_fg,
        CheckStatus::Warning => p.status.warning_fg,
        CheckStatus::Running => p.accent.fg,
        CheckStatus::Passing => p.status.success_fg,
        CheckStatus::Info => p.text.secondary,
    };
    let selector = format!("check-row-{index}");
    let mut row = div()
        .id(SharedString::from(format!("check-{}", item.id)))
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .px(px(SPACE_2))
        .py(px(SPACE_2))
        .rounded(px(massorca_ui::tokens::RADIUS_MD))
        .child(
            massorca_ui::Icon::new(item.status.icon())
                .size(massorca_ui::IconSize::Small)
                .color(icon_color),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_BODY_SM)
                        .text_color(p.text.primary)
                        .child(item.title),
                )
                .children(item.detail.map(|detail| {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(detail)
                })),
        )
        .child(
            div()
                .flex_none()
                .child(Badge::text(item.status.label()).tone(item.status.badge_tone())),
        );
    if let Some(action) = item.action {
        let handle = handle.clone();
        row = row
            .cursor_pointer()
            .hover(move |style| style.bg(p.fill.hover_canvas))
            .active(move |style| style.bg(p.fill.pressed_canvas))
            .on_click(move |_, _, cx| {
                let action = action.clone();
                let _ = handle.update(cx, |shell, cx| match action {
                    CheckAction::RetryGit => shell.retry_source_control(cx),
                    CheckAction::OpenSourceControl => {
                        shell.select_project_tab(ProjectTab::SourceControl, cx);
                    }
                    CheckAction::OpenSession(id) => {
                        shell.close_file(cx);
                        shell.open_session(&id, cx);
                        cx.notify();
                    }
                    CheckAction::OpenTerminal {
                        workspace,
                        terminal,
                    } => {
                        shell.open_session_terminal(&workspace, &terminal, cx);
                    }
                });
            });
    }
    row.into_any_element()
}

/// The Source control tab: the panel of the active workspace, or the state it is in.
fn source_control(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let theme = *cx.theme();
    let sync_offered = shell.store.read(cx).state().git_sync;
    let Some(workspace) = shell.project_sidebar_workspace(cx) else {
        return zero_workspace_source_control(shell, handle, &theme, cx);
    };
    let git = shell.store.read(cx).state().git(&workspace);
    let body = if shell.service.is_none() && git.is_none() {
        note(
            "Source control",
            "Connect to the MassOrca service to view Git changes.",
            &theme,
        )
    } else {
        match panel_view(git) {
            PanelView::Loading => note("Reading the changes", "", &theme),
            PanelView::NotRepository => EmptyState::new(
                "source-control-folder",
                "This folder is not a Git repository.",
            )
            .icon(IconName::GitBranch)
            .explanation("Source control needs Git. You can keep working in the folder as it is.")
            .into_any_element(),
            PanelView::Failed { message } => {
                ErrorState::new("source-control-failed", "Could not read the changes.")
                    .explanation(message)
                    .on_retry(retry(handle))
                    .into_any_element()
            }
            PanelView::Ready(panel) => panel_body(shell, handle, &panel, &theme, sync_offered),
        }
    };
    div()
        .flex_1()
        .min_h_0()
        .child(ScrollArea::new("source-control-scroll").child(body))
        .into_any_element()
}

/// Asks the service again for a panel that could not read its changes.
fn retry(handle: &WeakEntity<Shell>) -> impl Fn(&mut gpui::Window, &mut App) + 'static {
    let handle = handle.clone();
    move |_, cx| {
        let _ = handle.update(cx, |shell, cx| shell.retry_source_control(cx));
    }
}

/// What the panel's rows need from the shell: who to ask, whether a call is out, which file is open.
struct Rows<'a> {
    handle: &'a WeakEntity<Shell>,
    busy: bool,
    open: Option<&'a str>,
    theme: &'a Theme,
}

/// The panel of a workspace that has its status: the branch, notices, the commit box, the changes
/// in their groups and the history.
fn panel_body(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    panel: &Panel,
    theme: &Theme,
    sync_offered: bool,
) -> AnyElement {
    let busy = shell.source_control.busy;
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .p(px(SPACE_3))
        .child(branch_line(panel, theme));
    if sync_offered {
        column = column.child(sync_row(handle, busy));
    }
    if let Some(operation) = panel.operation {
        column = column.child(
            Banner::new(
                "source-control-operation",
                BannerVariant::Warning,
                operation,
            )
            .detail("Resolve it in your terminal, then come back."),
        );
    }
    if let Some(reason) = &panel.degraded {
        column = column.child(
            Banner::new(
                "source-control-degraded",
                BannerVariant::Warning,
                "Live updates are off for this workspace.",
            )
            .detail(reason.clone()),
        );
    }
    if let Some(error) = &shell.source_control.error {
        column = column.child(Banner::new(
            "source-control-error",
            BannerVariant::Danger,
            error.clone(),
        ));
    }
    if let Some(note) = &shell.source_control.notice {
        let variant = match note.tone {
            SyncTone::Info => BannerVariant::Info,
            SyncTone::Warning => BannerVariant::Warning,
        };
        column = column.child(Banner::new(
            "source-control-notice",
            variant,
            note.text.clone(),
        ));
    }
    if panel.truncated {
        column = column.child(Banner::new(
            "source-control-truncated",
            BannerVariant::Info,
            "Only the first changes are listed.",
        ));
    }
    column = column.child(commit_box(shell, handle, panel, theme));
    if panel.is_clean() {
        column = column.child(note("Nothing to commit.", "", theme));
    }
    let rows = Rows {
        handle,
        busy,
        open: shell
            .source_control
            .open
            .as_ref()
            .map(|open| open.path.as_str()),
        theme,
    };
    let groups = [
        group(
            "Conflicted",
            &panel.conflicted,
            Group::Conflicted,
            None,
            &rows,
        ),
        group(
            "Staged changes",
            &panel.staged,
            Group::Staged,
            Some(bulk_button(&rows, "Unstage all", true)),
            &rows,
        ),
        group(
            "Changes",
            &panel.changes,
            Group::Changed,
            Some(bulk_button(&rows, "Stage all", false)),
            &rows,
        ),
        group("Untracked", &panel.untracked, Group::Untracked, None, &rows),
    ];
    column
        .children(groups.into_iter().flatten())
        .child(history(&panel.history, theme))
        .into_any_element()
}

/// The branch with its upstream, its ahead and behind counts, and the states that need a word.
fn branch_line(panel: &Panel, theme: &Theme) -> AnyElement {
    let branch = &panel.branch;
    let mut line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child(branch.name.clone()),
        );
    if branch.detached {
        line = line.child(Badge::text("Detached HEAD").tone(BadgeTone::Warning));
    }
    if let Some(upstream) = &branch.upstream {
        line = line.child(caption(format!("→ {upstream}"), theme));
    }
    if branch.ahead > 0 || branch.behind > 0 {
        line = line.child(caption(
            format!("↑{} ↓{}", branch.ahead, branch.behind),
            theme,
        ));
    }
    if branch.upstream_gone {
        line = line.child(caption("Upstream is gone", theme));
    }
    if branch.unborn {
        line = line.child(caption("No commits yet", theme));
    }
    line.into_any_element()
}

/// Fetch, Pull and Push for the workspace the panel shows. Each waits while a call is out.
fn sync_row(handle: &WeakEntity<Shell>, busy: bool) -> AnyElement {
    let mut row = div().flex().flex_wrap().items_center().gap(px(SPACE_1));
    for action in SyncAction::ALL {
        let handle = handle.clone();
        row = row.child(
            Button::new(action.button_id(), action.label())
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .disabled(busy)
                .on_click(move |_, cx| {
                    let _ = handle.update(cx, |shell, cx| shell.run_sync(action, cx));
                }),
        );
    }
    row.into_any_element()
}

/// The message field, the refusals the service gave, and the Commit button (A49).
fn commit_box(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    panel: &Panel,
    theme: &Theme,
) -> AnyElement {
    let form = &shell.source_control.commit;
    let submit = handle.clone();
    let label = if panel.branch.detached {
        "Commit anyway"
    } else {
        "Commit"
    };
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(shell.source_control.commit_field.clone());
    if let Some(message) = &form.message_error {
        column = column.child(
            div()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.status.danger_fg)
                .child(message.clone()),
        );
    }
    if let Some(error) = &form.error {
        column = column.child(Banner::new(
            "source-control-commit-error",
            BannerVariant::Danger,
            error.clone(),
        ));
    }
    let generate = handle.clone();
    let waiting = form.busy() || form.generating();
    column
        .child(
            div()
                .flex()
                .justify_end()
                .gap(px(SPACE_1))
                .child(
                    Button::new("source-control-generate-message", "Generate")
                        .variant(ButtonVariant::Secondary)
                        .leading_icon(IconName::Sparkles)
                        .loading(form.generating())
                        .disabled(waiting || panel.is_clean())
                        .tooltip("Have the session's agent write the commit message")
                        .on_click(move |_, cx| {
                            let _ =
                                generate.update(cx, |shell, cx| shell.generate_commit_message(cx));
                        }),
                )
                .child(
                    Button::new("source-control-commit", label)
                        .variant(ButtonVariant::Primary)
                        .disabled(waiting)
                        .on_click(move |_, cx| {
                            let _ = submit.update(cx, |shell, cx| shell.submit_commit(cx));
                        }),
                ),
        )
        .into_any_element()
}

/// The groups the changes are listed in. Each has its own actions (stage, unstage, discard, or none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Conflicted,
    Staged,
    Changed,
    Untracked,
}

/// One group with its heading, its count, an optional bulk action and its rows. None when empty.
fn group(
    title: &str,
    rows: &[ChangeRow],
    kind: Group,
    action: Option<AnyElement>,
    ctx: &Rows,
) -> Option<AnyElement> {
    if rows.is_empty() {
        return None;
    }
    let heading = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_OVERLINE)
                .text_color(ctx.theme.palette.text.tertiary)
                .child(format!("{title} · {}", rows.len())),
        )
        .children(action);
    let items: Vec<AnyElement> = rows.iter().map(|row| change_row(row, kind, ctx)).collect();
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .child(heading)
            .children(items)
            .into_any_element(),
    )
}

/// One changed file: its name and folder, a click that opens its diff, its line counts and status
/// letter, and its actions.
fn change_row(row: &ChangeRow, kind: Group, ctx: &Rows) -> AnyElement {
    let key = format!("source-control-{kind:?}-{}", row.path);
    let mut item = ListRow::new(SharedString::from(key), row.name.clone())
        .leading(RowLeading::Icon(IconName::FileText))
        .tooltip(row.path.clone())
        .selected(ctx.open == Some(row.path.as_str()));
    if !row.directory.is_empty() {
        item = item.secondary(row.directory.clone());
    }
    if let Some(file) = open_file_of(row, kind) {
        let handle = ctx.handle.clone();
        item = item.on_click(move |_, _, cx| {
            let _ = handle.update(cx, |shell, cx| shell.open_file(file.clone(), cx));
        });
    }
    let trailing = div()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .children(counts(row, ctx.theme))
        .child(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(ctx.theme.palette.text.secondary)
                .child(row.letter),
        )
        .children(row_actions(row, kind, ctx));
    let selector = format!("source-control-row-{kind:?}-{}", row.path);
    div()
        .debug_selector(move || selector.clone())
        .child(item.trailing(trailing))
        .into_any_element()
}

/// The diff a row opens: the staged side for the staged group, the working tree otherwise. A conflict
/// opens nothing; it is resolved in the editor.
fn open_file_of(row: &ChangeRow, kind: Group) -> Option<OpenFile> {
    let target = match kind {
        Group::Staged => DiffTarget::Staged,
        Group::Changed | Group::Untracked => DiffTarget::Worktree,
        Group::Conflicted => return None,
    };
    Some(OpenFile {
        path: row.path.clone(),
        target,
        original_path: row.original_path.clone(),
        kind: row.kind,
    })
}

/// "+3 -1" for a text change, "binary" for a binary one, nothing where git counts no lines.
fn counts(row: &ChangeRow, theme: &Theme) -> Option<Div> {
    if row.binary {
        return Some(
            div()
                .text_style(TYPE_MONO_SM)
                .text_color(theme.palette.text.tertiary)
                .child("binary"),
        );
    }
    let (added, removed) = row.lines?;
    Some(
        div()
            .flex()
            .gap(px(SPACE_1))
            .text_style(TYPE_MONO_SM)
            .child(
                div()
                    .text_color(theme.palette.diff.add_fg)
                    .child(format!("+{added}")),
            )
            .child(
                div()
                    .text_color(theme.palette.diff.remove_fg)
                    .child(format!("-{removed}")),
            ),
    )
}

/// The row's own buttons: unstage in the staged group; stage and discard in the changed and untracked
/// groups; none for a conflict.
fn row_actions(row: &ChangeRow, kind: Group, ctx: &Rows) -> Vec<AnyElement> {
    match kind {
        Group::Conflicted => Vec::new(),
        Group::Staged => vec![stage_button(row, true, ctx)],
        Group::Changed | Group::Untracked => {
            vec![
                stage_button(row, false, ctx),
                discard_button(row, kind == Group::Untracked, ctx),
            ]
        }
    }
}

fn stage_button(row: &ChangeRow, staged: bool, ctx: &Rows) -> AnyElement {
    let (icon, name, verb) = if staged {
        (IconName::Minus, format!("Unstage {}", row.name), "unstage")
    } else {
        (IconName::Plus, format!("Stage {}", row.name), "stage")
    };
    let path = row.path.clone();
    let handle = ctx.handle.clone();
    IconButton::new(
        SharedString::from(format!("source-control-{verb}-{}", row.path)),
        icon,
        name,
    )
    .disabled(ctx.busy)
    .on_click(move |_, cx| {
        let _ = handle.update(cx, |shell, cx| {
            shell.set_staged(Some(path.clone()), staged, cx);
        });
    })
    .into_any_element()
}

/// Asks before discarding one file's changes (decision 0013).
fn discard_button(row: &ChangeRow, untracked: bool, ctx: &Rows) -> AnyElement {
    let path = row.path.clone();
    let handle = ctx.handle.clone();
    IconButton::new(
        SharedString::from(format!("source-control-discard-{}", row.path)),
        IconName::RotateCcw,
        format!("Discard changes in {}", row.name),
    )
    .disabled(ctx.busy)
    .on_click(move |_, cx| {
        let target = DiscardTarget {
            path: path.clone(),
            untracked,
        };
        let _ = handle.update(cx, |shell, cx| shell.open_discard(vec![target.clone()], cx));
    })
    .into_any_element()
}

/// "Stage all" or "Unstage all" for a whole group.
fn bulk_button(ctx: &Rows, label: &'static str, staged: bool) -> AnyElement {
    let handle = ctx.handle.clone();
    Button::new(label, label)
        .variant(ButtonVariant::Ghost)
        .size(ButtonSize::Compact)
        .disabled(ctx.busy)
        .on_click(move |_, cx| {
            let _ = handle.update(cx, |shell, cx| shell.set_staged(None, staged, cx));
        })
        .into_any_element()
}

/// The first page of the branch's commits, newest first.
fn history(history: &History, theme: &Theme) -> AnyElement {
    let mut column = div().flex().flex_col().gap(px(SPACE_1)).child(
        div()
            .text_style(TYPE_OVERLINE)
            .text_color(theme.palette.text.tertiary)
            .child("Commits in branch"),
    );
    match history {
        History::Loading => column = column.child(caption("Reading the history", theme)),
        History::Failed { message } => {
            column = column.child(caption(message.clone(), theme));
        }
        History::Loaded { commits, more } => {
            if commits.is_empty() {
                column = column.child(caption("No commits yet.", theme));
            }
            for commit in commits {
                column = column.child(commit_line(commit, theme));
            }
            if *more {
                column = column.child(caption("Showing the latest commits.", theme));
            }
        }
    }
    column.into_any_element()
}

fn commit_line(commit: &CommitRow, theme: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .min_w_0()
        .child(
            div()
                .flex_none()
                .text_style(TYPE_MONO_SM)
                .text_color(theme.palette.text.tertiary)
                .child(commit.short_id.clone()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.primary)
                .child(commit.subject.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_style(TYPE_CAPTION)
                .text_color(theme.palette.text.tertiary)
                .child(commit.author.clone()),
        )
}

/// A title and a line of explanation, for a state the panel is in.
fn note(title: &str, text: &str, theme: &Theme) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .p(px(SPACE_3))
        .child(
            div()
                .text_style(TYPE_BODY_STRONG)
                .text_color(theme.palette.text.primary)
                .child(title.to_owned()),
        )
        .child(caption(text.to_owned(), theme))
        .into_any_element()
}

fn caption(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.tertiary)
        .child(text.into())
}

/// An existing linked git worktree discovered on disk for a project without a registered workspace row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DetectedWorktree {
    pub(super) name: String,
    pub(super) path: PathBuf,
    pub(super) branch: Option<String>,
}

/// Discovers linked git worktrees under `project.path/.git/worktrees` that are not yet registered
/// in `workspaces`.
pub(super) fn discover_unregistered_worktrees(
    project: &Project,
    workspaces: &[Workspace],
) -> Vec<DetectedWorktree> {
    if project.kind != ProjectKind::Git || project.path.trim().is_empty() {
        return Vec::new();
    }
    let worktrees_meta = Path::new(&project.path).join(".git").join("worktrees");
    let Ok(entries) = std::fs::read_dir(&worktrees_meta) else {
        return Vec::new();
    };
    let mut registered_keys: BTreeSet<String> = workspaces
        .iter()
        .map(|ws| normalize_path_key(Path::new(&ws.path)))
        .collect();
    registered_keys.insert(normalize_path_key(Path::new(&project.path)));

    let mut found = Vec::new();
    for entry in entries.flatten() {
        let meta_dir = entry.path();
        if !meta_dir.is_dir() {
            continue;
        }
        let Ok(raw_gitdir) = std::fs::read_to_string(meta_dir.join("gitdir")) else {
            continue;
        };
        let gitdir_trimmed = raw_gitdir.trim();
        if gitdir_trimmed.is_empty() {
            continue;
        }
        let gitdir_path = PathBuf::from(gitdir_trimmed);
        let resolved_gitdir = if gitdir_path.is_absolute() {
            gitdir_path
        } else {
            meta_dir.join(gitdir_path)
        };
        let Some(checkout_dir) = resolved_gitdir.parent() else {
            continue;
        };
        if !checkout_dir.is_dir() {
            continue;
        }
        let canonical = std::fs::canonicalize(checkout_dir)
            .map(strip_windows_verbatim_prefix)
            .unwrap_or_else(|_| checkout_dir.to_path_buf());
        let key = normalize_path_key(&canonical);
        if registered_keys.contains(&key) {
            continue;
        }
        registered_keys.insert(key);
        let branch = std::fs::read_to_string(meta_dir.join("HEAD"))
            .ok()
            .and_then(|head| {
                head.trim()
                    .strip_prefix("ref: refs/heads/")
                    .map(str::to_owned)
            });
        let name = canonical
            .file_name()
            .and_then(|value| value.to_str())
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
        found.push(DetectedWorktree {
            name,
            path: canonical,
            branch,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    found
}

fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = path.to_str()
            && let Some(stripped) = raw.strip_prefix(r"\\?\")
        {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn normalize_path_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path)
        .map(strip_windows_verbatim_prefix)
        .unwrap_or_else(|_| strip_windows_verbatim_prefix(path.to_path_buf()));
    let text = resolved.to_string_lossy().replace('\\', "/");
    let trimmed = text.trim_end_matches('/');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_owned()
    }
}

fn detected_worktrees_for_project(
    shell: &Shell,
    project_id: &str,
    cx: &App,
) -> Vec<DetectedWorktree> {
    let state = shell.store.read(cx).state();
    let Some(project) = state.project(project_id) else {
        return Vec::new();
    };
    discover_unregistered_worktrees(project, &state.workspaces)
}

fn unregistered_worktrees_section(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    project_id: &str,
    cx: &App,
) -> Option<AnyElement> {
    let detected = detected_worktrees_for_project(shell, project_id, cx);
    if detected.is_empty() {
        return None;
    }
    let theme = *cx.theme();
    let can_adopt =
        shell.service.is_some() && shell.store.read(cx).state().connection.is_connected();
    let mut column = div()
        .debug_selector(|| "files-unregistered-worktrees".to_owned())
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(SPACE_1))
        .p(px(SPACE_2))
        .border_t_1()
        .border_color(theme.palette.border.subtle)
        .child(
            div()
                .text_style(TYPE_OVERLINE)
                .text_color(theme.palette.text.tertiary)
                .child("Existing Git worktrees"),
        );
    for (index, worktree) in detected.into_iter().enumerate() {
        let project_id = project_id.to_owned();
        let adopt_handle = handle.clone();
        let detail = worktree
            .branch
            .clone()
            .unwrap_or_else(|| worktree.path.display().to_string());
        let adoptable = can_adopt && worktree.branch.is_some();
        let name = worktree.name.clone();
        let button = Button::new(
            SharedString::from(format!("adopt-worktree-{index}")),
            "Adopt",
        )
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .disabled(!adoptable)
        .on_click(move |_, cx| {
            let wt = worktree.clone();
            let pid = project_id.clone();
            let _ = adopt_handle.update(cx, |shell, cx| {
                shell.adopt_unregistered_worktree(&pid, wt, cx);
            });
        });
        column = column.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_BODY_SM)
                                .text_color(theme.palette.text.primary)
                                .child(name),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_style(TYPE_CAPTION)
                                .text_color(theme.palette.text.tertiary)
                                .child(detail),
                        ),
                )
                .child(button),
        );
    }
    Some(column.into_any_element())
}

fn zero_workspace_source_control(
    shell: &Shell,
    handle: &WeakEntity<Shell>,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let Some(project_id) = shell.project_sidebar_project(cx) else {
        return note(
            "No workspace selected",
            "Open a workspace or session to see its changes.",
            theme,
        );
    };
    let state = shell.store.read(cx).state();
    let Some(project) = state.project(&project_id) else {
        return note(
            "No workspace selected",
            "Open a workspace or session to see its changes.",
            theme,
        );
    };
    if project.kind == ProjectKind::Folder {
        return EmptyState::new(
            "source-control-folder",
            "This folder is not a Git repository.",
        )
        .icon(IconName::GitBranch)
        .explanation("Browse and edit project files in the Files tab.")
        .into_any_element();
    }
    let can_register =
        shell.service.is_some() && state.connection.is_connected() && state.workspace_in_place;
    let register_handle = handle.clone();
    let register_project = project.id.clone();
    let mut empty = EmptyState::new("source-control-no-workspace", "No workspace registered yet")
        .icon(IconName::GitBranch)
        .explanation(
            "Register the repository root as a workspace to view diffs, stage files, and commit.",
        );
    if can_register {
        empty = empty.action(
            Button::new("source-control-register-root", "Register repository folder")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .on_click(move |_, cx| {
                    let pid = register_project.clone();
                    let _ = register_handle.update(cx, |shell, cx| {
                        shell.register_project_in_place(&pid, cx);
                    });
                }),
        );
    }
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .p(px(SPACE_2))
        .child(empty);
    if let Some(worktrees) = unregistered_worktrees_section(shell, handle, &project_id, cx) {
        column = column.child(worktrees);
    }
    column.into_any_element()
}

impl Shell {
    /// Registers a git project's root checkout as its in-place workspace.
    pub(super) fn register_project_in_place(&mut self, project_id: &str, cx: &mut Context<Self>) {
        let Some(handle) = self.service.clone() else {
            return;
        };
        let params = WorkspaceCreateParams {
            project: project_id.to_owned(),
            name: String::new(),
            branch: None,
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: None,
            request_id: None,
            no_setup: true,
            unique_name: false,
            name_generated: false,
            in_place: true,
            startup_agent: None,
        };
        cx.spawn(async move |_, _| {
            let _ = handle.create_workspace(params).await;
        })
        .detach();
        cx.notify();
    }

    /// Adopts an existing unregistered linked git worktree into the project's workspace list.
    pub(super) fn adopt_unregistered_worktree(
        &mut self,
        project_id: &str,
        worktree: DetectedWorktree,
        cx: &mut Context<Self>,
    ) {
        let (Some(handle), Some(branch)) = (self.service.clone(), worktree.branch) else {
            return;
        };
        let params = WorkspaceCreateParams {
            project: project_id.to_owned(),
            name: worktree.name,
            branch: Some(branch),
            base: None,
            existing_branch: false,
            refresh_base: false,
            path: Some(worktree.path.display().to_string()),
            request_id: None,
            no_setup: true,
            unique_name: false,
            name_generated: false,
            in_place: false,
            startup_agent: None,
        };
        cx.spawn(async move |_, _| {
            let _ = handle.create_workspace(params).await;
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::marketplace::UnavailableMarketplace;
    use crate::model::regions::Region;
    use crate::model::teams::{TeamsSource, UnavailableTeams};
    use crate::model::workspace_flow::ProjectChoice;
    use crate::service::fixtures::{project, workspace};
    use crate::service::{
        Command as BridgeCommand, ConnectionState, FileCommand, Script, ServiceHandle, StoreUpdate,
    };
    use crate::shell::bind_keys;
    use crate::store::ServiceStore;
    use base64::Engine as _;
    use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext};
    use massorca_protocol::methods::files::{FileEntry, FileKind, FileList, FileRead};
    use massorca_protocol::methods::projects::ProjectInspection;
    use massorca_ui::{Appearance, Theme};
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    struct Rig {
        shell: Entity<Shell>,
        _updates: UnboundedSender<StoreUpdate>,
        script: Script,
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        draw(cx);
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("no element with selector {selector}"));
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    fn rig(
        cx: &mut TestAppContext,
        projects: Vec<Project>,
        workspaces: Vec<Workspace>,
    ) -> (Rig, &mut VisualTestContext) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (updates, rx) = unbounded_channel();
        let (handle, script) = ServiceHandle::scripted();
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let store = cx.new(|cx| ServiceStore::following(rx, cx));
            Shell::with_store(
                store,
                Some(handle),
                None,
                UnavailableTeams.teams(),
                Box::new(UnavailableMarketplace),
                window,
                cx,
            )
        });
        updates
            .send(StoreUpdate::Connection(ConnectionState::Connected {
                server: "massorca".into(),
                version: "0.1.0".into(),
            }))
            .expect("store listens");
        updates
            .send(StoreUpdate::FilesOffered(true))
            .expect("store listens");
        updates
            .send(StoreUpdate::FileSearchOffered(true))
            .expect("store listens");
        updates
            .send(StoreUpdate::WorkspaceInPlaceOffered(true))
            .expect("store listens");
        updates
            .send(StoreUpdate::Resync {
                projects,
                workspaces,
            })
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);
        (
            Rig {
                shell,
                _updates: updates,
                script,
            },
            cx,
        )
    }

    #[gpui::test]
    fn zero_workspace_project_browses_and_opens_files_in_work_panel_from_home(
        cx: &mut TestAppContext,
    ) {
        let mut proj = project("p1", "notes");
        proj.kind = ProjectKind::Folder;
        proj.path = "/tmp/notes".to_owned();
        let (mut rig, cx) = rig(cx, vec![proj], Vec::new());

        rig.shell.update(cx, |shell, cx| {
            shell.home_project = Some(ProjectChoice::Project("p1".to_owned()));
            shell.model.show_region(Region::ProjectSidebar);
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);

        let Some(BridgeCommand::Files(FileCommand::List { params, reply })) = rig.script.next()
        else {
            panic!("expected project-scoped file.list");
        };
        assert_eq!(params.workspace, "");
        assert_eq!(params.project.as_deref(), Some("p1"));
        reply
            .send(Ok(FileList {
                path: String::new(),
                entries: vec![FileEntry {
                    name: "README.md".into(),
                    name_lossy: false,
                    kind: FileKind::File,
                    size: Some(8),
                    modified_ms: None,
                }],
                truncated: false,
            }))
            .expect("reply sent");
        cx.run_until_parked();
        draw(cx);

        click(cx, "file-row-0");
        cx.run_until_parked();
        draw(cx);

        let Some(BridgeCommand::Files(FileCommand::Read { params, reply })) = rig.script.next()
        else {
            panic!("expected project-scoped file.read");
        };
        assert_eq!(params.workspace, "");
        assert_eq!(params.project.as_deref(), Some("p1"));
        assert_eq!(params.path, "README.md");
        reply
            .send(Ok(FileRead {
                path: "README.md".into(),
                size: 8,
                offset: 0,
                content_base64: Some(base64::engine::general_purpose::STANDARD.encode("# Notes\n")),
                binary: false,
                too_large: false,
            }))
            .expect("read reply sent");
        cx.run_until_parked();
        draw(cx);

        rig.shell.read_with(cx, |shell, _| {
            assert!(shell.model().region_visible(Region::WorkPanel));
            let tabs = shell.editor_tabs_for_project("p1");
            assert_eq!(tabs.len(), 1);
            assert_eq!(tabs[0].rel_path, "README.md");
            assert!(tabs[0].ephemeral);
        });
        assert!(cx.debug_bounds("work-editor-pane").is_some());
        assert!(cx.debug_bounds("button:files-edit").is_some());

        // Clicking the Edit button in the sidebar promotes the project-scoped tab to pinned.
        click(cx, "button:files-edit");
        cx.run_until_parked();
        rig.shell.read_with(cx, |shell, _| {
            let tabs = shell.editor_tabs_for_project("p1");
            assert_eq!(tabs.len(), 1);
            assert!(!tabs[0].ephemeral);
        });
    }

    #[gpui::test]
    fn zero_workspace_git_project_discovers_and_adopts_unregistered_worktrees(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_dir = dir.path().join("repo");
        let wt_dir = dir.path().join("repo-wt");
        let existing_wt_dir = dir.path().join("already-wt");
        std::fs::create_dir_all(&wt_dir).expect("create wt dir");
        std::fs::create_dir_all(&existing_wt_dir).expect("create existing wt dir");
        let wt_meta = repo_dir.join(".git").join("worktrees").join("feat");
        std::fs::create_dir_all(&wt_meta).expect("create meta");
        std::fs::write(
            wt_meta.join("gitdir"),
            format!("{}\n", wt_dir.join(".git").display()),
        )
        .expect("write gitdir");
        std::fs::write(wt_meta.join("HEAD"), "ref: refs/heads/feat/sidebar\n").expect("write HEAD");

        let existing_meta = repo_dir.join(".git").join("worktrees").join("existing");
        std::fs::create_dir_all(&existing_meta).expect("create existing meta");
        std::fs::write(
            existing_meta.join("gitdir"),
            format!("{}\n", existing_wt_dir.join(".git").display()),
        )
        .expect("write gitdir");
        std::fs::write(existing_meta.join("HEAD"), "ref: refs/heads/feat/old\n")
            .expect("write HEAD");

        let mut proj = project("p1", "repo");
        proj.kind = ProjectKind::Git;
        proj.path = repo_dir.display().to_string();

        let detected = discover_unregistered_worktrees(&proj, &[]);
        assert_eq!(detected.len(), 2);

        let mut registered_ws = workspace("w-old", "p1", "existing", 1);
        registered_ws.path = existing_wt_dir.display().to_string();
        let filtered = discover_unregistered_worktrees(&proj, &[registered_ws]);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].name, "repo-wt");
        assert_eq!(filtered[0].branch.as_deref(), Some("feat/sidebar"));

        let (mut rig, cx) = rig(cx, vec![proj], Vec::new());
        rig.shell.update(cx, |shell, cx| {
            shell.home_project = Some(ProjectChoice::Project("p1".to_owned()));
            shell.model.show_region(Region::ProjectSidebar);
            cx.notify();
        });
        cx.run_until_parked();
        draw(cx);

        assert!(cx.debug_bounds("files-unregistered-worktrees").is_some());
        assert!(cx.debug_bounds("button:adopt-worktree-0").is_some());
        click(cx, "button:adopt-worktree-1");
        cx.run_until_parked();

        let adopted = loop {
            match rig.script.next() {
                Some(BridgeCommand::Create { params, .. }) => break params,
                Some(BridgeCommand::Files(FileCommand::List { reply, .. })) => {
                    let _ = reply.send(Ok(FileList {
                        path: String::new(),
                        entries: Vec::new(),
                        truncated: false,
                    }));
                }
                Some(_) => {}
                None => panic!("expected workspace.create for adopted worktree"),
            }
        };
        assert_eq!(adopted.project, "p1");
        assert_eq!(adopted.name, "repo-wt");
        assert_eq!(adopted.branch.as_deref(), Some("feat/sidebar"));
        assert!(!adopted.in_place);
    }

    #[gpui::test]
    fn add_project_auto_registers_in_place_workspace_only_for_git_repos(cx: &mut TestAppContext) {
        let (mut rig, cx) = rig(cx, Vec::new(), Vec::new());
        rig.shell
            .update_in(cx, |shell, window, cx| shell.open_add_project(window, cx));
        rig.shell.update(cx, |shell, cx| {
            shell
                .dialogs
                .add_project
                .as_mut()
                .expect("dialog open")
                .form
                .path = "/repos/demo".to_owned();
            shell.submit_add_project(cx);
        });
        cx.run_until_parked();

        let add_reply = loop {
            match rig.script.next() {
                Some(BridgeCommand::InspectProject { reply, .. }) => {
                    let _ = reply.send(Ok(ProjectInspection {
                        path: "/repos/demo".to_owned(),
                        kind: ProjectKind::Git,
                        registered: None,
                    }));
                    cx.run_until_parked();
                }
                Some(BridgeCommand::AddProject { reply, .. }) => break reply,
                Some(_) => {}
                None => panic!("expected project.add"),
            }
        };
        let mut added = project("p-git", "demo");
        added.kind = ProjectKind::Git;
        add_reply.send(Ok(added)).expect("reply sent");
        cx.run_until_parked();

        let Some(BridgeCommand::Create { params, .. }) = rig.script.next() else {
            panic!("expected automatic in-place workspace.create for git repo");
        };
        assert_eq!(params.project, "p-git");
        assert!(params.in_place);

        // Folder projects must not trigger in-place git registration.
        let mut folder = project("p-folder", "notes");
        folder.kind = ProjectKind::Folder;
        rig.shell.update(cx, |shell, cx| {
            shell.finish_add_project(Ok(folder), cx);
        });
        cx.run_until_parked();
        assert!(rig.script.next().is_none());
    }
}
