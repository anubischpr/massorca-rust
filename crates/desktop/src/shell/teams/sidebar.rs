//! The Sidebar in Bot Teams mode (D-WS-29, screens 4.1): "All teams", every team with its
//! Conference room and Board, then the Projects of the team in view. Each row is a SidebarRow.

use super::super::Shell;
use super::super::change;
use super::super::sidebar::row_focus;
use super::super::tooltip::with_tooltip;
use super::super::workspace_dialogs::MenuTarget;
use super::dialogs::TeamConfirm;
use super::filters::sidebar_filters_button;
use super::new_project::new_project_button;
use super::team_shape;
use crate::model::navigation::Page;
use crate::model::shell::HostReach;
use crate::model::teams::{
    ChildRow, ProjectId, ProjectRow, ProjectRowKind, ProjectsSection, TeamId, TeamPage, TeamRow,
    TeamsSidebar,
};
use gpui::{AnyElement, App, Context, Div, FocusHandle, WeakEntity, Window, div, prelude::*, px};
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::menu::{MenuEntry, MenuItem};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::sidebar_row::{HostConnection, SidebarRow};
use massorca_ui::components::team_character::{CharacterState, TeamCharacterMark};
use massorca_ui::tokens::{
    SPACE_1, SPACE_2, SPACE_HALF, TYPE_BODY_SM, TYPE_CAPTION, TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// Actions in the right-click context menu of a Bot Teams project row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum ProjectMenuRow {
    Edit,
    LinkTeam,
    ToggleArchive,
    Delete,
}

/// Appends the Bot Teams rows to the Sidebar column, below its search field.
pub(in crate::shell) fn teams_list(
    column: Div,
    sidebar: &TeamsSidebar,
    shell: &WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let theme = *cx.theme();
    let mut column = column.child(all_teams_row(sidebar.all_teams_selected, shell, window, cx));
    if !sidebar.connected {
        return column.child(note("Bot Teams is not connected.", &theme));
    }
    if sidebar.teams.is_empty() {
        column = column.child(note("No teams yet", &theme));
    }
    for (index, team) in sidebar.teams.iter().enumerate() {
        column = column.child(team_rows(team, index, shell, window, cx));
    }
    match &sidebar.projects {
        Some(section) => column
            .child(teams_projects_header(
                section.team,
                sidebar.show_archived_projects,
                shell,
                &theme,
            ))
            .child(projects_rows(section, shell, window, cx)),
        None => column,
    }
}

/// The PROJECTS header of the team in view: Filters, Show archived, and New project (4.1).
fn teams_projects_header(
    team: TeamId,
    show_archived: bool,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> impl IntoElement {
    let toggle_shell = shell.clone();
    let archive_icon = if show_archived {
        IconName::Eye
    } else {
        IconName::EyeOff
    };
    let archive_toggle = div()
        .debug_selector(|| "teams-show-archived".to_owned())
        .child(with_tooltip(
            IconButton::new("teams-show-archived", archive_icon, "Show archived")
                .size(ButtonSize::Compact)
                .toggle(show_archived)
                .on_click(move |_, cx| {
                    let _ = toggle_shell.update(cx, |shell, cx| {
                        let shown = shell.model.teams().shows_archived_projects();
                        shell.model.teams_mut().set_show_archived_projects(!shown);
                        cx.notify();
                    });
                }),
            "Show archived",
        ));
    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .pt(px(SPACE_2 + SPACE_HALF))
        .pb(px(SPACE_1))
        .px(px(SPACE_2))
        .child(
            div()
                .text_style(TYPE_OVERLINE)
                .text_color(theme.palette.text.secondary)
                .child("PROJECTS"),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(SPACE_HALF))
                .child(sidebar_filters_button(shell))
                .child(archive_toggle)
                .child(new_project_button(team, shell)),
        )
}

/// "All teams" is the mode's home: the Bot teams page with the team cards (D-AG-13).
fn all_teams_row(
    selected: bool,
    shell: &WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let focus = row_focus(window, cx, "teams-all".into());
    let shell = shell.clone();
    SidebarRow::nav("teams-all", IconName::LayoutGrid, "All teams")
        .focus_handle(focus)
        .tab_stop(true)
        .selected(selected)
        .on_click(move |_, _, cx| change(&shell, cx, |shell| shell.model.open_page(Page::Home)))
}

/// A team's row, then its Conference room and Board. A team whose host is unreachable dims only
/// itself and shows how long ago it was reached (A10).
fn team_rows(
    team: &TeamRow,
    index: usize,
    shell: &WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let theme = *cx.theme();
    let focus = row_focus(window, cx, format!("team-{index}"));
    let char_state = if team.working {
        CharacterState::Working
    } else if team.waiting {
        CharacterState::Waiting
    } else {
        CharacterState::Idle
    };
    let mut row = match team.reach {
        HostReach::Connected => {
            let mut row = SidebarRow::team(
                format!("team-row-{index}"),
                TeamCharacterMark::new(team_shape(team.character), team.name.clone())
                    .id(format!("sidebar-team-char-{}", team.id.0))
                    .state(char_state),
                team.name.clone(),
            );
            if team.working {
                row = row.trailing(
                    div()
                        .debug_selector(move || format!("sidebar-team-working-{}", team.id.0))
                        .child(Badge::text("Working").tone(BadgeTone::Accent)),
                );
            } else if team.waiting {
                row = row.trailing(
                    div()
                        .debug_selector(move || format!("sidebar-team-waiting-{}", team.id.0))
                        .child(Badge::text("Waiting").tone(BadgeTone::Warning)),
                );
            }
            row
        }
        // An unreachable team reads like its host row: the status glyph, dimmed (A10).
        HostReach::Unreachable { .. } => SidebarRow::host(
            format!("team-row-{index}"),
            team.name.clone(),
            HostConnection::Unreachable,
        ),
    }
    .focus_handle(focus)
    .tab_stop(true)
    .selected(team.selected);
    if let HostReach::Unreachable { minutes } = team.reach {
        row = row
            .dimmed(true)
            .secondary(format!("Last known state, {minutes} min ago"));
    }
    let conference = TeamPage::Conference(team.id);
    let shell_for_row = shell.clone();
    let mut column = div().flex().flex_col().child(row.on_click(move |_, _, cx| {
        change(&shell_for_row, cx, move |shell| {
            shell.model.open_team_page(conference)
        });
    }));
    for (child, key) in [(&team.conference, "conference"), (&team.board, "board")] {
        let focus = row_focus(window, cx, format!("team-{index}-{key}"));
        column = column.child(child_row(child, index, key, focus, shell, &theme));
    }
    column
}

fn child_row(
    child: &ChildRow,
    index: usize,
    key: &str,
    focus: FocusHandle,
    shell: &WeakEntity<Shell>,
    theme: &massorca_ui::Theme,
) -> impl IntoElement {
    let icon = match child.page {
        TeamPage::Board(_) => IconName::Kanban,
        _ => IconName::MessagesSquare,
    };
    let page = child.page;
    let shell = shell.clone();
    let hint = div()
        .text_style(TYPE_CAPTION)
        .text_color(theme.palette.text.tertiary)
        .child(child.hint.clone());
    SidebarRow::nav(format!("team-{index}-{key}-row"), icon, child.label)
        .level(1)
        .focus_handle(focus)
        .tab_stop(true)
        .selected(child.selected)
        .trailing(hint)
        .on_click(move |_, _, cx| change(&shell, cx, move |shell| shell.model.open_team_page(page)))
}

/// The Projects section of the team in view: Files, Memory, Routines and its projects (4.1).
fn projects_rows(
    section: &ProjectsSection,
    shell: &WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let mut column = div().flex().flex_col().gap(px(SPACE_HALF));
    for (index, row) in section.rows.iter().enumerate() {
        let focus = row_focus(window, cx, format!("project-row-{index}"));
        column = column.child(project_row(section.team, row, index, focus, shell));
    }
    column
}

fn project_row(
    section_team: TeamId,
    row: &ProjectRow,
    index: usize,
    focus: FocusHandle,
    shell: &WeakEntity<Shell>,
) -> AnyElement {
    let icon = match row.kind {
        ProjectRowKind::Files => IconName::Folder,
        ProjectRowKind::Memory => IconName::Brain,
        ProjectRowKind::Routines => IconName::Repeat,
        ProjectRowKind::Project(_) => IconName::FolderTree,
    };
    let page = row.page;
    let click_shell = shell.clone();
    let mut item = SidebarRow::nav(format!("project-{index}"), icon, row.label.clone())
        .focus_handle(focus)
        .tab_stop(true)
        .selected(row.selected)
        .on_click(move |_, _, cx| {
            change(&click_shell, cx, move |shell| {
                shell.model.open_team_page(page)
            })
        });
    if row.archived {
        item = item
            .dimmed(true)
            .trailing(Badge::text("Archived").tone(BadgeTone::Neutral));
    }
    if let Some(owner) = &row.linked_from {
        item = item.secondary(format!("From {owner}"));
    }
    if let ProjectRowKind::Project(project_id) = row.kind {
        let menu_shell = shell.clone();
        item = item.on_context_menu(move |window, cx| {
            let _ = menu_shell.update(cx, |shell, cx| {
                shell.open_team_project_menu(section_team, project_id, window, cx);
            });
        });
        return div()
            .debug_selector(move || format!("sidebar-team-project-{}", project_id.0))
            .child(item)
            .into_any_element();
    }
    item.into_any_element()
}

impl Shell {
    /// Opens the right-click context menu for a Bot Teams project row in the Sidebar.
    pub(super) fn open_team_project_menu(
        &mut self,
        team: TeamId,
        project: ProjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((owner_team, project_data)) = self.model.teams().project_owner(team, project)
        else {
            return;
        };
        let owner_id = owner_team.id;
        let archive_label = if project_data.archived {
            "Unarchive"
        } else {
            "Archive"
        };
        let archive_icon = if project_data.archived {
            IconName::Eye
        } else {
            IconName::EyeOff
        };
        let entries = vec![
            MenuItem::new("Edit").icon(IconName::Pencil).into(),
            MenuItem::new("Link team").icon(IconName::Users).into(),
            MenuItem::new(archive_label).icon(archive_icon).into(),
            MenuEntry::Separator,
            MenuItem::new("Delete")
                .icon(IconName::Trash2)
                .destructive()
                .into(),
        ];
        let rows = vec![
            Some(ProjectMenuRow::Edit),
            Some(ProjectMenuRow::LinkTeam),
            Some(ProjectMenuRow::ToggleArchive),
            None,
            Some(ProjectMenuRow::Delete),
        ];
        self.open_menu(
            entries,
            MenuTarget::TeamProject {
                team: owner_id,
                project,
                rows,
            },
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Dispatches a chosen row from a Bot Teams project context menu.
    pub(in crate::shell) fn run_project_menu_action(
        &mut self,
        owner_team: TeamId,
        project: ProjectId,
        action: ProjectMenuRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ProjectMenuRow::Edit => self.open_edit_project(owner_team, project, window, cx),
            ProjectMenuRow::LinkTeam => {
                self.open_link_project_team(owner_team, project, window, cx)
            }
            ProjectMenuRow::ToggleArchive => self.toggle_project_archived(owner_team, project, cx),
            ProjectMenuRow::Delete => {
                let Some(name) = self
                    .model
                    .teams()
                    .team(owner_team)
                    .and_then(|t| t.project(project))
                    .map(|p| p.name.clone())
                else {
                    return;
                };
                self.open_team_confirm(
                    TeamConfirm::DeleteProject {
                        team: owner_team,
                        project,
                        name,
                        error: None,
                    },
                    cx,
                );
            }
        }
    }
}

fn note(text: &'static str, theme: &massorca_ui::Theme) -> impl IntoElement {
    div()
        .px(px(SPACE_2))
        .py(px(SPACE_1))
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(text)
}

#[cfg(test)]
mod tests {
    use crate::model::navigation::Mode;
    use crate::service::fixtures::team as wire_team;
    use crate::service::{StoreUpdate, TeamSwarmRead, TeamsRead};
    use crate::shell::service_tests::{draw, rig};
    use gpui::TestAppContext;
    use massorca_protocol::methods::teams::{
        MonitorState, SwarmCharacter, SystemRoleKind, TeamCharacter, TeamLaneQueue,
        TeamSwarmConfig, TeamSwarmState, TeamSystemRole,
    };

    #[gpui::test]
    fn sidebar_draws_coordinator_character_when_team_row_diverges(cx: &mut TestAppContext) {
        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = wire_team("t1", "Platform");
        record.team.character = TeamCharacter::Blob;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t1".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t1".into(),
                    config: TeamSwarmConfig {
                        team_id: "t1".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: vec![TeamSystemRole {
                        id: "t1:coordinator".into(),
                        team_id: "t1".into(),
                        role: SystemRoleKind::Coordinator,
                        character: SwarmCharacter::Circle,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        enabled: true,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                    }],
                    monitor_state: MonitorState::Sleeping,
                    missions: Vec::new(),
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            assert_eq!(shell.model.navigation().mode, Mode::BotTeams);
            cx.notify();
        });
        draw(cx);

        rig.shell.read_with(cx, |shell, _| {
            let sidebar = shell.model.bot_teams_sidebar();
            assert_eq!(sidebar.teams.len(), 1);
            assert_eq!(sidebar.teams[0].character, TeamCharacter::Circle);
        });
        assert!(cx.debug_bounds("team-character").is_some());
    }

    #[gpui::test]
    fn right_clicking_project_row_opens_context_menu_and_runs_actions(cx: &mut TestAppContext) {
        use super::ProjectMenuRow;
        use crate::data::SampleDataSource;
        use crate::model::teams::{ProjectId, SampleTeamsSource, TeamId, TeamPage};
        use crate::shell::Shell;
        use crate::shell::service_tests::click;
        use crate::shell::teams::dialogs::{TeamConfirm, TeamDialog};
        use gpui::{Modifiers, MouseButton};
        use massorca_ui::{Appearance, Theme};

        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            crate::shell::bind_keys(cx);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell.model.open_team_page(TeamPage::Board(TeamId(1)));
            cx.notify();
        });
        draw(cx);

        let row = cx
            .debug_bounds("sidebar-team-project-1")
            .expect("project row renders in Bot Teams sidebar");
        cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
        draw(cx);
        assert!(
            cx.debug_bounds("menu-panel").is_some(),
            "right-clicking project row must open context menu"
        );

        // Edit opens Edit project dialog.
        shell.update_in(cx, |shell, window, cx| {
            shell.dialogs.menu = None;
            shell.run_project_menu_action(
                TeamId(1),
                ProjectId(1),
                ProjectMenuRow::Edit,
                window,
                cx,
            );
        });
        shell.read_with(cx, |shell, _| {
            assert!(matches!(
                shell.team_dialog,
                Some(TeamDialog::EditProject(_))
            ));
        });
        shell.update(cx, |shell, cx| shell.close_team_dialog(cx));

        // Link team opens LinkTeam dialog.
        shell.update_in(cx, |shell, window, cx| {
            shell.run_project_menu_action(
                TeamId(1),
                ProjectId(1),
                ProjectMenuRow::LinkTeam,
                window,
                cx,
            );
        });
        shell.read_with(cx, |shell, _| {
            assert!(matches!(shell.team_dialog, Some(TeamDialog::LinkTeam(_))));
        });
        shell.update(cx, |shell, cx| shell.close_team_dialog(cx));

        // Archive hides the project until Show archived is toggled on, then Unarchive restores it.
        shell.update_in(cx, |shell, window, cx| {
            shell.run_project_menu_action(
                TeamId(1),
                ProjectId(1),
                ProjectMenuRow::ToggleArchive,
                window,
                cx,
            );
        });
        draw(cx);
        assert!(
            cx.debug_bounds("sidebar-team-project-1").is_none(),
            "archived project is hidden from sidebar by default"
        );
        click(cx, "icon-button:teams-show-archived");
        draw(cx);
        assert!(
            cx.debug_bounds("sidebar-team-project-1").is_some(),
            "archived project shows when Show archived is toggled on"
        );

        // Delete opens DeleteProject confirmation.
        shell.update_in(cx, |shell, window, cx| {
            shell.run_project_menu_action(
                TeamId(1),
                ProjectId(1),
                ProjectMenuRow::Delete,
                window,
                cx,
            );
        });
        shell.read_with(cx, |shell, _| {
            assert!(matches!(
                shell.team_confirm,
                Some(TeamConfirm::DeleteProject {
                    team: TeamId(1),
                    project: ProjectId(1),
                    ..
                })
            ));
        });
    }

    #[gpui::test]
    fn sidebar_shows_working_state_for_cross_team_delegation_and_returns_to_idle(
        cx: &mut TestAppContext,
    ) {
        use massorca_protocol::methods::teams::{
            MissionStatus, SwarmWorker, SwarmWorkerStatus, TeamMission,
        };

        let (rig, cx) = rig(cx, &[("p1", "alpha")]);
        let primary = wire_team("t1", "Platform");
        let marketing = wire_team("t2", "Marketing");
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![primary, marketing]),
            }))
            .expect("store listens");
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t2".into(),
                number: 1,
                state: Ok(TeamSwarmState {
                    team_id: "t2".into(),
                    config: TeamSwarmConfig {
                        team_id: "t2".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 1,
                    },
                    system_roles: Vec::new(),
                    monitor_state: MonitorState::Awake,
                    missions: vec![TeamMission {
                        id: "m-mkt".into(),
                        team_id: "t2".into(),
                        room_message_id: None,
                        title: "Campaign".into(),
                        goal: "Launch campaign".into(),
                        status: MissionStatus::Active,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Awake,
                        monitor_last_check_at_ms: None,
                        tasks: Vec::new(),
                        workers: Vec::new(),
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        closed_at_ms: None,
                    }],
                    active_workers: vec![SwarmWorker {
                        id: "w-mkt".into(),
                        team_id: "t2".into(),
                        mission_id: "m-mkt".into(),
                        name: "copy-worker".into(),
                        role: "Copywriter".into(),
                        brief: "Write post".into(),
                        character: SwarmCharacter::Circle,
                        kind: "claude".into(),
                        model: None,
                        effort: None,
                        read_only: false,
                        status: SwarmWorkerStatus::Running,
                        task_id: None,
                        session_id: None,
                        workspace_id: None,
                        branch: None,
                        bring_back: None,
                        created_at_ms: 1,
                        updated_at_ms: 1,
                        closed_at_ms: None,
                    }],
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 1,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            cx.notify();
        });
        draw(cx);

        rig.shell.read_with(cx, |shell, _| {
            let sidebar = shell.model.bot_teams_sidebar();
            assert!(!sidebar.teams[0].working);
            assert!(sidebar.teams[1].working);
            assert_eq!(sidebar.teams[1].conference.hint, "1 active");
            assert_eq!(sidebar.teams[1].board.hint, "1 task");
        });
        assert!(cx.debug_bounds("team-character").is_some());
        assert!(cx.debug_bounds("sidebar-team-working-2").is_some());

        // Complete Marketing's mission -> sidebar returns to Idle.
        rig.updates
            .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
                team: "t2".into(),
                number: 2,
                state: Ok(TeamSwarmState {
                    team_id: "t2".into(),
                    config: TeamSwarmConfig {
                        team_id: "t2".into(),
                        max_concurrent_workers: 5,
                        updated_at_ms: 2,
                    },
                    system_roles: Vec::new(),
                    monitor_state: MonitorState::Sleeping,
                    missions: vec![TeamMission {
                        id: "m-mkt".into(),
                        team_id: "t2".into(),
                        room_message_id: None,
                        title: "Campaign".into(),
                        goal: "Launch campaign".into(),
                        status: MissionStatus::Completed,
                        coordinator_session_id: None,
                        monitor_state: MonitorState::Sleeping,
                        monitor_last_check_at_ms: None,
                        tasks: Vec::new(),
                        workers: Vec::new(),
                        created_at_ms: 1,
                        updated_at_ms: 2,
                        closed_at_ms: Some(2),
                    }],
                    active_workers: Vec::new(),
                    queue: TeamLaneQueue {
                        capacity: 5,
                        running_count: 0,
                        queued_count: 0,
                        running: Vec::new(),
                        queued: Vec::new(),
                    },
                    room_senders: Vec::new(),
                }),
            }))
            .expect("store listens");
        cx.run_until_parked();
        draw(cx);

        rig.shell.read_with(cx, |shell, _| {
            let sidebar = shell.model.bot_teams_sidebar();
            assert!(!sidebar.teams[1].working);
            assert_eq!(sidebar.teams[1].conference.hint, "Nothing open");
            assert_eq!(sidebar.teams[1].board.hint, "No tasks");
        });
        assert!(cx.debug_bounds("sidebar-team-working-2").is_none());
    }
}
