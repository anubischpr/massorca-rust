//! A team project (D-WS-31, screens 4.4): a minimalist Board view with a header `Board` | `Brief`
//! pill toggle to inspect the project's brief. Editing, team links, archiving, and deletion live
//! in the project's sidebar context menu and Edit project dialog.

use super::super::Shell;
use super::home::team_character;
use super::{board_columns, team_character_state, team_pill, team_shape};
use crate::model::shell_state::ShellModel;
use crate::model::teams::{BoardOwner, ProjectId, TeamId, TeamPage};
use gpui::{
    AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled,
    WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::teams::CodeSource;
use massorca_ui::components::badge::{Badge, BadgeTone};
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::segmented_control::{
    Segment, SegmentedControl, SegmentedSize, SegmentedStyle,
};
use massorca_ui::components::team_character::TeamCharacterMark;
use massorca_ui::tokens::{
    RADIUS_FULL, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5, SPACE_6,
    SPACE_HALF, TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, TextStyled, Theme};

/// Height of the project header row, matching the Board header.
const HEADER_HEIGHT: f32 = 56.0;

/// Which view of a project page is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProjectViewTab {
    #[default]
    Board,
    Brief,
}

/// The project page: minimalist header with `team_pill` and `Board` | `Brief` pill toggle,
/// showing ONLY the project's Board by default or its Brief when toggled.
pub(in crate::shell) fn project_page(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    team: TeamId,
    project: ProjectId,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let Some(_team_data) = model.teams().team(team) else {
        return note("This project is gone.", &theme).into_any_element();
    };
    let Some((owner_team, project_data)) = model.teams().project_owner(team, project) else {
        return note("This project is gone.", &theme).into_any_element();
    };
    let owner_team_id = owner_team.id;
    let tab_state = window.use_keyed_state(
        SharedString::from(format!("project-view-tab-{}", project.0)),
        cx,
        |_, _| ProjectViewTab::Board,
    );
    let active_tab = *tab_state.read(cx);
    let selected_tab = match active_tab {
        ProjectViewTab::Board => 0,
        ProjectViewTab::Brief => 1,
    };
    let view_toggle = SegmentedControl::new(
        "project-view-toggle",
        "Project view",
        vec![Segment::text("Board"), Segment::text("Brief")],
    )
    // INTEGRATION_SEAM_W8_1: switch to SegmentedStyle::Pill
    .style(SegmentedStyle::Sunken)
    .size(SegmentedSize::Compact)
    .selected(selected_tab)
    .on_change(move |index, _, cx| {
        tab_state.update(cx, |tab, cx| {
            *tab = if index == 1 {
                ProjectViewTab::Brief
            } else {
                ProjectViewTab::Board
            };
            cx.notify();
        });
    });

    let mut linked_pills = Vec::new();
    for linked_key in &project_data.linked_team_ids {
        let Some(linked_team) = model.teams().team_by_wire_key(linked_key) else {
            continue;
        };
        if linked_team.id == owner_team_id {
            continue;
        }
        let linked_id = linked_team.id;
        let linked_name = linked_team.name.clone();
        let linked_char = team_character(linked_team);
        let linked_state = team_character_state(linked_team);
        let nav_shell = shell.clone();
        let palette = theme.palette;
        linked_pills.push(
            div()
                .id(format!("project-linked-team-{}", linked_id.0))
                .debug_selector(move || format!("project-linked-team-pill-{}", linked_id.0))
                .flex()
                .items_center()
                .gap(px(SPACE_1 + SPACE_HALF))
                .h(px(SIZE_CONTROL_DEFAULT))
                .px(px(SPACE_2))
                .rounded(px(RADIUS_FULL))
                .border_1()
                .border_color(palette.border.subtle)
                .bg(palette.surface.sunken)
                .cursor_pointer()
                .hover(move |style| style.bg(palette.fill.hover_canvas))
                .on_click(move |_, _, cx| {
                    let _ = nav_shell.update(cx, |shell, cx| {
                        shell
                            .model
                            .open_team_page(TeamPage::Project(linked_id, project));
                        cx.notify();
                    });
                })
                .child(
                    TeamCharacterMark::new(team_shape(linked_char), linked_name.clone())
                        .id(format!("project-linked-team-char-{}", linked_id.0))
                        .size(16.0)
                        .state(linked_state),
                )
                .child(
                    div()
                        .text_style(TYPE_BODY_STRONG)
                        .text_color(palette.text.secondary)
                        .child(linked_name),
                ),
        );
    }

    let header = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(SPACE_3))
        .h(px(HEADER_HEIGHT))
        .px(px(SPACE_5))
        .border_b_1()
        .border_color(theme.palette.border.subtle)
        .debug_selector(|| "project-header".to_owned())
        .child(
            div()
                .text_style(TYPE_TITLE_SM)
                .text_color(theme.palette.text.primary)
                .child(project_data.name.clone()),
        )
        .child(team_pill(
            TeamPage::Project(owner_team_id, project),
            &owner_team.name,
            team_character(owner_team),
            team_character_state(owner_team),
            shell,
            window,
            cx,
        ))
        .children(linked_pills)
        .when(project_data.archived, |row| {
            row.child(
                div()
                    .debug_selector(|| "project-archived-badge".to_owned())
                    .child(Badge::tag("Archived").tone(BadgeTone::Neutral)),
            )
        })
        .child(div().flex_1())
        .child(
            div()
                .debug_selector(|| "project-view-toggle".to_owned())
                .child(view_toggle),
        );

    let body = match active_tab {
        ProjectViewTab::Board => div()
            .flex_1()
            .min_h_0()
            .mt(px(SPACE_4))
            .debug_selector(|| "project-board-view".to_owned())
            .child(board_columns(
                model,
                shell,
                BoardOwner::Project(owner_team_id, project),
                SPACE_5,
                window,
                cx,
            ))
            .into_any_element(),
        ProjectViewTab::Brief => {
            let brief = if project_data.brief.trim().is_empty() {
                "No brief yet.".to_owned()
            } else {
                project_data.brief.clone()
            };
            let edit_brief = {
                let shell = shell.clone();
                Button::new("project-edit-brief", "Edit brief")
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |window, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.open_edit_brief(owner_team_id, project, window, cx)
                        });
                    })
            };
            let goal = project_data.goal.trim();
            div()
                .id("project-brief-view")
                .debug_selector(|| "project-brief-view".to_owned())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(SPACE_6))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_4))
                        .when(!goal.is_empty(), |col| {
                            col.child(section("Goal", &theme).child(body(goal.to_owned(), &theme)))
                        })
                        .child(
                            section("Brief", &theme)
                                .child(body(brief, &theme))
                                .child(div().flex().child(edit_brief)),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .id("project-page")
        .flex()
        .flex_col()
        .size_full()
        .child(header)
        .child(body)
        .into_any_element()
}

/// The code source choices, None first, in the order the control and the New project form list them (decision 0126).
pub(super) const CODE_CHOICES: [CodeSource; 3] = [
    CodeSource::None,
    CodeSource::ExistingRepository,
    CodeSource::NewFolderWithGit,
];

/// The index of a recorded code source's choice. No code source, and a kind this build does not know, select None.
pub(super) fn code_index(source: Option<CodeSource>) -> usize {
    CODE_CHOICES
        .iter()
        .position(|choice| Some(*choice) == source)
        .unwrap_or(0)
}

/// Why a team with Workspaces off cannot connect a project's code, as the service refuses it (decision 0120).
pub(super) const WORKSPACES_OFF: &str =
    "Turn on Workspaces for this team in Edit team to connect its projects to code.";

fn section(title: &'static str, theme: &Theme) -> gpui::Div {
    div().flex().flex_col().gap(px(SPACE_2)).child(
        div()
            .text_style(TYPE_CAPTION)
            .text_color(theme.palette.text.secondary)
            .child(title),
    )
}

fn body(text: String, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.primary)
        .child(text)
}

fn note(text: &'static str, theme: &Theme) -> impl IntoElement {
    div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.tertiary)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::SampleDataSource;
    use crate::model::navigation::Page;
    use crate::model::teams::{SampleTeamsSource, TeamPage};
    use crate::shell::service_tests::click;
    use crate::shell::teams::dialogs::TeamConfirm;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use massorca_ui::{Appearance, Theme as UiTheme};

    fn shell(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        cx.update(|cx| {
            UiTheme::set(Appearance::Dark, cx);
            crate::shell::bind_keys(cx);
        });
        cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        })
    }

    /// Opens the sample project's page and draws it.
    fn open_project(shell: &Entity<Shell>, cx: &mut VisualTestContext) {
        shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell
                .model
                .open_team_page(TeamPage::Project(TeamId(1), ProjectId(1)));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn the_project_page_shows_board_only_by_default_and_toggles_to_brief(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        open_project(&shell, cx);

        assert!(cx.debug_bounds("project-header").is_some());
        assert!(cx.debug_bounds("project-view-toggle").is_some());
        assert!(
            cx.debug_bounds("project-board-view").is_some(),
            "Board view must show by default"
        );
        assert!(
            cx.debug_bounds("project-brief-view").is_none(),
            "Brief view must be hidden while Board is active"
        );
        assert!(cx.debug_bounds("project-linked-workspaces").is_none());

        // Toggle to Brief.
        click(cx, "segment-label-1");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("project-brief-view").is_some());
        assert!(cx.debug_bounds("project-board-view").is_none());

        // Toggle back to Board.
        click(cx, "segment-label-0");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("project-board-view").is_some());
        assert!(cx.debug_bounds("project-brief-view").is_none());
    }

    #[gpui::test]
    fn the_project_page_links_its_board_to_a_workspaces_project(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        open_project(&shell, cx);
        shell.update(cx, |shell, cx| {
            shell.set_project_link(TeamId(1), ProjectId(1), Some("massorca-rust".into()), cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.read_with(cx, |shell, _| {
            let project = shell
                .model()
                .teams()
                .team(TeamId(1))
                .and_then(|team| team.project(ProjectId(1)))
                .unwrap();
            assert_eq!(project.link.as_deref(), Some("massorca-rust"));
        });
    }

    #[gpui::test]
    fn the_brief_saves_from_the_edit_dialog_and_closes_it(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        open_project(&shell, cx);
        shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_brief(TeamId(1), ProjectId(1), window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        shell.read_with(cx, |shell, _| assert!(shell.team_dialog.is_none()));
    }

    #[gpui::test]
    fn deleting_the_project_returns_to_its_team_board(cx: &mut TestAppContext) {
        let (shell, cx) = shell(cx);
        open_project(&shell, cx);
        shell.update(cx, |shell, cx| {
            shell.open_team_confirm(
                TeamConfirm::DeleteProject {
                    team: TeamId(1),
                    project: ProjectId(1),
                    name: "Desarrollo onboarding".into(),
                    error: None,
                },
                cx,
            );
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.update(cx, |shell, cx| shell.confirm_team_delete(cx));
        shell.read_with(cx, |shell, _| {
            let team = shell.model().teams().team(TeamId(1)).unwrap();
            assert!(team.project(ProjectId(1)).is_none());
            assert_eq!(
                shell.model().navigation().page,
                Page::Team(TeamPage::Board(TeamId(1)))
            );
        });
    }

    #[gpui::test]
    fn linked_service_project_moves_link_details_into_edit_project_and_updates_via_service(
        cx: &mut TestAppContext,
    ) {
        use crate::service::fixtures::{project as wire_project, team as wire_team};
        use crate::service::{Command, ProjectRecord, StoreUpdate, TeamCommand, TeamsRead};
        use crate::shell::service_tests::{draw, rig};
        use massorca_protocol::methods::teams::{Board, TeamProject};

        let (mut rig, cx) = rig(cx, &[("p1", "alpha"), ("p2", "beta")]);
        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![wire_project("ws-1", "alpha"), wire_project("ws-2", "beta")],
                workspaces: Vec::new(),
            })
            .expect("store listens");
        let mut record = wire_team("t1", "Desarrollo");
        record.team.workspaces = true;
        record.projects.push(ProjectRecord {
            project: TeamProject {
                id: "tp1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: Vec::new(),
                archived: false,
                name: "Checkout".into(),
                goal: String::new(),
                brief: String::new(),
                created_at_ms: 1,
                source_project: Some("ws-1".into()),
                source_project_name: Some("alpha".into()),
                source_kind: None,
                code_source: Some(CodeSource::ExistingRepository),
            },
            board: Board {
                project_id: Some("tp1".into()),
                ..crate::service::fixtures::base_board()
            },
        });
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell
                .model
                .open_team_page(TeamPage::Project(TeamId(1), ProjectId(2)));
            cx.notify();
        });
        draw(cx);
        assert!(
            cx.debug_bounds("project-linked-workspaces").is_none(),
            "project page body must stay minimalist (Board only) without inline Workspaces link block"
        );

        // Opening Edit project shows the Connected to code summary and Advanced options.
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_edit_project(TeamId(1), ProjectId(2), window, cx);
        });
        draw(cx);
        assert!(cx.debug_bounds("edit-project-code-summary").is_some());
        assert!(cx.debug_bounds("edit-project-advanced-body").is_none());
        click(cx, "edit-project-advanced-toggle");
        draw(cx);
        assert!(cx.debug_bounds("edit-project-advanced-body").is_some());
        assert!(cx.debug_bounds("project-linked-workspaces").is_some());
        rig.shell
            .update(cx, |shell, cx| shell.close_team_dialog(cx));

        // Change link to ws-2 (beta).
        rig.shell.update(cx, |shell, cx| {
            shell.set_project_source_link(
                TeamId(1),
                ProjectId(2),
                Some("ws-2".into()),
                Some("beta".into()),
                cx,
            );
        });
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::SetSourceProject {
            team,
            project,
            source_project,
            ..
        })) = rig.script.next()
        else {
            panic!("expected SetSourceProject command");
        };
        assert_eq!(
            (team.as_str(), project.as_str(), source_project.as_str()),
            ("t1", "tp1", "ws-2")
        );

        // Unlink (None -> empty source_project).
        rig.shell.update(cx, |shell, cx| {
            shell.set_project_source_link(TeamId(1), ProjectId(2), None, None, cx);
        });
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::SetSourceProject { source_project, .. })) =
            rig.script.next()
        else {
            panic!("expected unlink SetSourceProject command");
        };
        assert_eq!(source_project, "");
    }

    #[test]
    fn a_recorded_code_source_selects_its_choice_and_none_selects_the_first() {
        assert_eq!(code_index(None), 0);
        assert_eq!(code_index(Some(CodeSource::None)), 0);
        assert_eq!(code_index(Some(CodeSource::ExistingRepository)), 1);
        assert_eq!(code_index(Some(CodeSource::NewFolderWithGit)), 2);
        assert_eq!(code_index(Some(CodeSource::Unknown)), 0);
    }

    #[gpui::test]
    fn shared_project_header_displays_owner_and_all_linked_team_pills(cx: &mut TestAppContext) {
        use crate::service::fixtures::team as wire_team;
        use crate::service::{ProjectRecord, StoreUpdate, TeamsRead};
        use crate::shell::service_tests::{draw, rig};
        use massorca_protocol::methods::teams::{Board, TeamProject};

        let (rig, cx) = rig(cx, &[]);
        let mut owner = wire_team("t1", "duwest");
        owner.projects.push(ProjectRecord {
            project: TeamProject {
                id: "tp1".into(),
                team_id: "t1".into(),
                owner_team_id: "t1".into(),
                linked_team_ids: vec!["t2".into()],
                archived: false,
                name: "Shared launch".into(),
                goal: String::new(),
                brief: String::new(),
                created_at_ms: 1,
                source_project: None,
                source_project_name: None,
                source_kind: None,
                code_source: None,
            },
            board: Board {
                project_id: Some("tp1".into()),
                ..crate::service::fixtures::base_board()
            },
        });
        let marketing = wire_team("t2", "Marketing");

        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![owner, marketing]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        let (owner_id, mkt_id, proj_id) = rig.shell.read_with(cx, |shell, _| {
            let teams = shell.model().teams();
            let owner = teams.team_by_wire_key("t1").expect("owner team");
            let mkt = teams.team_by_wire_key("t2").expect("marketing team");
            let proj = owner.projects.first().expect("shared project");
            (owner.id, mkt.id, proj.id)
        });

        rig.shell.update(cx, |shell, cx| {
            shell.model.press_mode_switch();
            shell
                .model
                .open_team_page(TeamPage::Project(owner_id, proj_id));
            cx.notify();
        });
        draw(cx);

        assert!(cx.debug_bounds("team-pill").is_some());
        assert_eq!(mkt_id, TeamId(3));
        assert!(
            cx.debug_bounds("project-linked-team-pill-3").is_some(),
            "shared project header must display linked Marketing team pill"
        );
    }
}
