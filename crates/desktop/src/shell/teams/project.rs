//! A team project (D-WS-31, screens 4.4): its brief, its own Board, a link to a Workspaces project on
//! the team's host, and delete. A brief is edited in a dialog; the link is one choice on a control.

use super::super::Shell;
use super::dialogs::TeamConfirm;
use super::home::team_character;
use super::{board_columns, team_character_state, team_pill};
use crate::model::shell::HostReach;
use crate::model::shell_state::ShellModel;
use crate::model::teams::{BoardOwner, LINK_NOT_SAVED, ProjectId, TeamId, TeamPage};
use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Styled, WeakEntity, Window, div,
    prelude::*, px,
};
use massorca_protocol::methods::teams::CodeSource;
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::segmented_control::{Segment, SegmentedControl};
use massorca_ui::tokens::{SPACE_2, SPACE_4, SPACE_6, TYPE_BODY_SM, TYPE_CAPTION, TYPE_HEADING};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// The Board area of the page is at least this tall, so an empty column keeps its height.
const BOARD_MIN_HEIGHT: f32 = 260.0;

/// The project page: brief, Board, link and delete, in the order of screen 4.4.
pub(in crate::shell) fn project_page(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    team: TeamId,
    project: ProjectId,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let Some(team_data) = model.teams().team(team) else {
        return note("This project is gone.", &theme).into_any_element();
    };
    let Some(project_data) = team_data.project(project) else {
        return note("This project is gone.", &theme).into_any_element();
    };
    let links = link_choices(model, &team_data.host);
    let (linkable, link_note) = link_state(
        team_data.workspaces,
        team_data.reach,
        project_data.link_saved,
    );
    let selected = project_data
        .source_project
        .as_ref()
        .and_then(|id| links.iter().position(|(choice_id, _)| choice_id == id))
        .or_else(|| {
            project_data
                .link
                .as_ref()
                .and_then(|link| links.iter().position(|(_, name)| name == link))
        })
        .map_or(0, |index| index + 1);
    let brief = if project_data.brief.is_empty() {
        "No brief yet.".to_owned()
    } else {
        project_data.brief.clone()
    };
    let link_control = link_control(shell, team, project, &links, selected, linkable);
    let edit_brief = {
        let shell = shell.clone();
        Button::new("project-edit-brief", "Edit brief")
            .variant(ButtonVariant::Secondary)
            .on_click(move |window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.open_edit_brief(team, project, window, cx)
                });
            })
    };
    let delete = {
        let shell = shell.clone();
        let name = project_data.name.clone();
        Button::new("project-delete", "Delete project")
            .variant(ButtonVariant::DangerGhost)
            .leading_icon(IconName::Trash2)
            .on_click(move |_, cx| {
                let confirm = TeamConfirm::DeleteProject {
                    team,
                    project,
                    name: name.clone(),
                    error: None,
                };
                let _ = shell.update(cx, |shell, cx| shell.open_team_confirm(confirm, cx));
            })
    };
    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_style(TYPE_HEADING)
                .text_color(theme.palette.text.primary)
                .child(project_data.name.clone()),
        )
        .child(team_pill(
            TeamPage::Project(team, project),
            &team_data.name,
            team_character(team_data),
            team_character_state(team_data),
            shell,
            window,
            cx,
        ));
    let brief_section = section("Brief", &theme)
        .child(body(brief, &theme))
        .child(edit_brief);
    let board_section =
        section("Board", &theme).child(div().min_h(px(BOARD_MIN_HEIGHT)).child(board_columns(
            model,
            shell,
            BoardOwner::Project(team, project),
            0.0,
            window,
            cx,
        )));
    let link_section = section("Link to a Workspaces project", &theme)
        .child(link_control)
        .children(project_data.link.as_deref().map(|linked| {
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.secondary)
                .debug_selector(|| "project-linked-workspaces".to_owned())
                .child(format!("Linked Workspaces project: {linked}"))
        }))
        .child(note(link_note, &theme));
    let code_control = code_control(
        shell,
        team,
        project,
        code_index(project_data.code_source),
        team_data.workspaces,
    );
    let code_section = section("Code source", &theme)
        .child(code_control)
        .child(note(code_note(team_data.workspaces), &theme));
    div()
        .id("project-page")
        .flex()
        .flex_col()
        .gap(px(SPACE_4))
        .p(px(SPACE_6))
        .size_full()
        .overflow_y_scroll()
        .child(header)
        .child(brief_section)
        .child(board_section)
        .child(link_section)
        .child(code_section)
        .child(div().flex().justify_end().child(delete))
        .into_any_element()
}

/// The Workspaces projects on the team's host, `(id, name)`, which a project can link to (4.4).
fn link_choices(model: &ShellModel, host: &str) -> Vec<(String, String)> {
    let mut choices: Vec<(String, String)> = Vec::new();
    for project in &model.snapshot().projects {
        if project.hosts.iter().any(|item| item.name == host)
            && !choices.iter().any(|(id, _)| id == &project.id)
        {
            choices.push((project.id.clone(), project.name.clone()));
        }
    }
    choices
}

/// "None" first, then each linkable project. A host that cannot link disables the control.
fn link_control(
    shell: &WeakEntity<Shell>,
    team: TeamId,
    project: ProjectId,
    links: &[(String, String)],
    selected: usize,
    linkable: bool,
) -> impl IntoElement {
    let segments = std::iter::once("None")
        .chain(links.iter().map(|(_, name)| name.as_str()))
        .map(Segment::text)
        .collect();
    let choices = links.to_vec();
    let shell = shell.clone();
    SegmentedControl::new("project-link", "Link to a Workspaces project", segments)
        .selected(selected)
        .disabled(!linkable)
        .on_change(move |index, _, cx| {
            let (source_id, link_name) = match index {
                0 => (None, None),
                index => choices
                    .get(index - 1)
                    .map(|(id, name)| (Some(id.clone()), Some(name.clone())))
                    .unwrap_or((None, None)),
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.set_project_source_link(team, project, source_id, link_name, cx)
            });
        })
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

/// The code source control, None first. With Workspaces off only None can be picked, so a recorded source can still be
/// cleared; each kind keeps the reason as its tooltip (decision 0126).
fn code_control(
    shell: &WeakEntity<Shell>,
    team: TeamId,
    project: ProjectId,
    selected: usize,
    workspaces: bool,
) -> impl IntoElement {
    let segments = CODE_CHOICES
        .iter()
        .enumerate()
        .map(|(index, choice)| {
            let segment = Segment::text(choice.label());
            if code_choice_enabled(workspaces, index) {
                segment
            } else {
                segment.disabled(true).tooltip(WORKSPACES_OFF)
            }
        })
        .collect();
    let shell = shell.clone();
    SegmentedControl::new("project-code-source", "Code source", segments)
        .selected(selected)
        .on_change(move |index, _, cx| {
            let Some(source) = CODE_CHOICES.get(index).copied() else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.set_project_code_source(team, project, source, cx)
            });
        })
}

/// Whether a choice of the code source control can be picked: None always, the kinds only with Workspaces on.
fn code_choice_enabled(workspaces: bool, index: usize) -> bool {
    workspaces || index == 0
}

/// The sentence under the code source control: why the kinds are off, or what recording one does.
fn code_note(workspaces: bool) -> &'static str {
    if workspaces {
        "Records where the code is. Nothing is cloned or created."
    } else {
        WORKSPACES_OFF
    }
}

impl Shell {
    /// Sends the picked code source as `team.project_update`. The page shows it when the read that follows the answer
    /// lands; a refusal leaves the recorded source as it was.
    pub(super) fn set_project_code_source(
        &mut self,
        team: TeamId,
        project: ProjectId,
        source: CodeSource,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let (Some(team_key), Some(project_key)) =
            (self.team_key(team, cx), self.project_key(project, cx))
        else {
            return;
        };
        cx.spawn(async move |_this, _cx| {
            let _ = service
                .set_project_code_source(team_key, project_key, source)
                .await;
        })
        .detach();
        cx.notify();
    }

    /// The service's id for a project, numbered the way the store numbers teams: the key `team_key` gives a team.
    fn project_key(&self, project: ProjectId, cx: &App) -> Option<String> {
        self.store
            .read(cx)
            .state()
            .team_ids
            .key(project.0)
            .map(str::to_owned)
    }
}

/// Why a team with Workspaces off cannot link a project, as the service refuses it (decision 0120).
const WORKSPACES_OFF: &str =
    "Turn on Workspaces for this team in Edit team to connect its projects to code.";

/// Whether a project's link control can be used, and the sentence under it. A team with Workspaces off cannot link;
/// a project the service reads keeps no link, so its control stays off on any host.
fn link_state(workspaces: bool, reach: HostReach, link_saved: bool) -> (bool, &'static str) {
    if !workspaces {
        return (false, WORKSPACES_OFF);
    }
    if !link_saved {
        return (false, LINK_NOT_SAVED);
    }
    if matches!(reach, HostReach::Connected) {
        (
            true,
            "Links the Board to a Workspaces project's tasks. Optional.",
        )
    } else {
        (
            false,
            "This host can't link projects. Connect it, or leave the link off.",
        )
    }
}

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

    #[test]
    fn a_project_the_service_reads_has_its_link_off_and_says_why() {
        assert_eq!(
            link_state(true, HostReach::Connected, false),
            (
                false,
                "Linking to Workspaces is not saved by the service yet."
            )
        );
        assert!(link_state(true, HostReach::Connected, true).0);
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

    #[test]
    fn a_team_with_workspaces_off_cannot_link_and_is_told_how_to_turn_it_on() {
        assert_eq!(
            link_state(false, HostReach::Connected, true),
            (false, WORKSPACES_OFF)
        );
    }

    #[test]
    fn with_workspaces_off_only_none_stays_pickable_and_the_kinds_say_why() {
        assert!(code_choice_enabled(false, 0));
        assert!(!code_choice_enabled(false, 1));
        assert!(!code_choice_enabled(false, 2));
        assert!(code_choice_enabled(true, 1));
        assert_eq!(code_note(false), WORKSPACES_OFF);
        assert!(code_note(true).starts_with("Records where the code is"));
    }

    #[gpui::test]
    fn linked_service_project_displays_and_can_be_changed_or_unlinked(cx: &mut TestAppContext) {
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
            cx.debug_bounds("project-linked-workspaces").is_some(),
            "linked Workspaces project summary must render on the project page"
        );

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
}
