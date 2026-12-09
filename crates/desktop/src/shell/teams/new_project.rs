//! The New project dialog of a team (pv96): a name, a goal and, in a team with Workspaces, the code's source
//! and an optional link to a Workspaces project on the team's host.

use std::path::Path;

use super::super::Shell;
use super::dialogs::{TeamDialog, labeled_field, watched_field};
use super::project::{CODE_CHOICES, code_index};
use crate::model::project_icon::ProjectGlyph;
use crate::model::service_view::LOCAL_HOST;
use crate::model::teams::{NewProject, ProjectDraft, TeamError, TeamId};
use crate::service::{ServiceHandle, StoreState};
use gpui::{
    App, AppContext, Context, Entity, Focusable, InteractiveElement, ParentElement, Styled,
    Subscription, WeakEntity, Window, div, px,
};
use massorca_protocol::methods::teams::{CodeSource, TeamProjectAddParams};
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::dialog::Dialog;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::picker::{PickerEvent, PickerItem, PickerState, PickerView};
use massorca_ui::components::popover::{OverlayLayer, PopoverWidth};
use massorca_ui::components::project_mark::lucide_icon;
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::text_field::TextField;
use massorca_ui::tokens::{SPACE_3, TYPE_BODY_SM};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

const SELECTOR_POPOVER_MAX_HEIGHT: f32 = 280.0;

/// One Workspaces project on the team's host offered in the New project form.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkspaceProjectOption {
    id: String,
    name: String,
    path: String,
    base_ref: Option<String>,
    glyph: ProjectGlyph,
}

impl WorkspaceProjectOption {
    fn detail_line(&self) -> String {
        match self
            .base_ref
            .as_deref()
            .map(str::trim)
            .filter(|b| !b.is_empty())
        {
            Some(base) => format!("{} · {}", self.path, base),
            None => self.path.clone(),
        }
    }

    fn to_picker_item(&self) -> PickerItem {
        let item = PickerItem::new(self.id.clone(), self.name.clone()).detail(self.detail_line());
        match &self.glyph {
            ProjectGlyph::Folder | ProjectGlyph::Image(_) => item.icon(IconName::Folder),
            ProjectGlyph::Lucide(name) => item.icon(lucide_icon(name).unwrap_or(IconName::Folder)),
            ProjectGlyph::Emoji(emoji) => item.emoji(emoji.clone()),
        }
    }
}

/// Filters `state.projects` to Workspaces projects belonging to `team_host` (excluding the internal `bot-teams` folder).
fn host_workspace_projects(state: &StoreState, team_host: &str) -> Vec<WorkspaceProjectOption> {
    if team_host != LOCAL_HOST {
        return Vec::new();
    }
    state
        .projects
        .iter()
        .filter(|project| {
            !Path::new(&project.path)
                .file_name()
                .is_some_and(|name| name == "bot-teams")
        })
        .map(|project| WorkspaceProjectOption {
            id: project.id.clone(),
            name: project.name.clone(),
            path: project.path.clone(),
            base_ref: project.base_ref.clone(),
            glyph: ProjectGlyph::of(project.icon.as_ref()),
        })
        .collect()
}

fn workspace_picker_items(options: &[WorkspaceProjectOption]) -> Vec<PickerItem> {
    if options.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::with_capacity(options.len() + 1);
    items.push(PickerItem::new("", "None (do not link)"));
    items.extend(options.iter().map(WorkspaceProjectOption::to_picker_item));
    items
}

/// The New project form: a name and a goal, and the code source + optional Workspaces project link when the team has
/// Workspaces on.
#[derive(Debug)]
pub(in crate::shell) struct NewProjectDialog {
    team: TeamId,
    name: Entity<TextField>,
    goal: Entity<TextField>,
    workspaces: bool,
    source_select: Entity<SelectView>,
    source: CodeSource,
    workspace_options: Vec<WorkspaceProjectOption>,
    workspace_picker: Entity<PickerView>,
    source_project: Option<String>,
    pub(super) error: Option<gpui::SharedString>,
    _subscriptions: Vec<Subscription>,
}

impl NewProjectDialog {
    /// The form's values, checked: a team without Workspaces records no code source.
    fn draft(&self, cx: &App) -> Result<ProjectDraft, TeamError> {
        NewProject {
            name: self.name.read(cx).text().to_owned(),
            goal: self.goal.read(cx).text().to_owned(),
            code_source: Some(self.source),
        }
        .check(self.workspaces)
    }
}

impl Shell {
    /// "New project" in the Sidebar's PROJECTS header (4.1). Nothing opens without a connected service.
    fn open_new_project(&mut self, team: TeamId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.teams().is_connected() {
            return;
        }
        let team_data = self.model.teams().team(team);
        let workspaces = team_data.is_some_and(|team| team.workspaces);
        let team_host = team_data.map(|team| team.host.clone()).unwrap_or_default();
        let workspace_options = host_workspace_projects(self.store.read(cx).state(), &team_host);
        let (name, name_events) = watched_field("Name", "Project name", window, cx);
        let (goal, goal_events) =
            watched_field("Goal", "What the project is for (optional)", window, cx);
        let source_select = cx.new(|cx| {
            SelectView::new(CODE_CHOICES.map(CodeSource::label), cx)
                .label("Code source")
                .selected(Some(code_index(Some(CodeSource::ExistingRepository))))
                .layer(OverlayLayer::Dialog)
        });
        let source_events = cx.subscribe_in(
            &source_select,
            window,
            |shell, _, event: &SelectEvent, _, cx| match event {
                SelectEvent::Changed(index) => shell.set_new_project_source(*index, cx),
            },
        );
        let items = workspace_picker_items(&workspace_options);
        let searchable = workspace_options.len() > 1;
        let picker_state = PickerState::new("Workspaces projects", items)
            .empty_match_title("No matching Workspaces projects");
        let workspace_picker = cx.new(|cx| {
            PickerView::new(
                "new-project-workspace",
                "Workspaces project",
                "Choose a Workspaces project (optional)",
                picker_state,
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .searchable(searchable)
            .clear_on_open()
            .max_height(SELECTOR_POPOVER_MAX_HEIGHT)
            .width(PopoverWidth::Large)
            .trigger_selector("new-project-workspace-trigger")
        });
        let workspace_events = cx.subscribe_in(
            &workspace_picker,
            window,
            |shell, picker, event: &PickerEvent, window, cx| {
                if let PickerEvent::Chosen(key) = event {
                    if key.is_empty() {
                        picker.update(cx, |p, cx| p.set_selected(None, cx));
                        shell.set_new_project_workspace_id(None, window, cx);
                    } else {
                        shell.set_new_project_workspace_id(Some(key.as_ref()), window, cx);
                    }
                }
            },
        );
        self.team_dialog = Some(TeamDialog::NewProject(NewProjectDialog {
            team,
            name,
            goal,
            workspaces,
            source_select,
            source: CodeSource::ExistingRepository,
            workspace_options,
            workspace_picker,
            source_project: None,
            error: None,
            _subscriptions: vec![name_events, goal_events, source_events, workspace_events],
        }));
        cx.notify();
    }

    /// Chooses the code source at `index`; an index the form does not offer keeps the choice.
    fn set_new_project_source(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(TeamDialog::NewProject(dialog)) = &mut self.team_dialog
            && let Some(source) = CODE_CHOICES.get(index)
        {
            dialog.source = *source;
        }
        cx.notify();
    }

    /// Selects or clears the Workspaces project linked to a new team project, pre-filling `Name` when empty.
    fn set_new_project_workspace_id(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(TeamDialog::NewProject(dialog)) = &mut self.team_dialog {
            let option =
                id.and_then(|target| dialog.workspace_options.iter().find(|opt| opt.id == target));
            dialog.source_project = option.map(|opt| opt.id.clone());
            if let Some(opt) = option
                && dialog.name.read(cx).text().trim().is_empty()
            {
                dialog
                    .name
                    .update(cx, |field, cx| field.set_text(&opt.name, window, cx));
            }
        }
        cx.notify();
    }

    /// Sends the New project form. A form the checks refuse reopens at once; the service's refusal reopens it with
    /// its message, and an accepted project shows once the teams are read again.
    pub(super) fn send_new_project(
        &mut self,
        service: ServiceHandle,
        dialog: NewProjectDialog,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let team = dialog.team;
        let draft = dialog.draft(cx);
        let selected_source_project = dialog.source_project.clone();
        let form = TeamDialog::NewProject(dialog);
        let draft = match draft {
            Ok(draft) => draft,
            Err(error) => return self.finish_team_dialog(form, Some(error.message().into()), cx),
        };
        let Some(team) = self.team_key(team, cx) else {
            let missing = TeamError::Missing.message();
            return self.finish_team_dialog(form, Some(missing.into()), cx);
        };
        let source_project = (draft.code_source == Some(CodeSource::ExistingRepository))
            .then_some(selected_source_project)
            .flatten();
        let params = TeamProjectAddParams {
            team,
            name: draft.name,
            goal: draft.goal,
            brief: None,
            source_project,
            code_source: draft.code_source,
        };
        cx.spawn(async move |this, cx| {
            let answer = service.add_team_project(params).await;
            this.update(cx, |shell, cx| {
                let message = answer.err().map(|refusal| refusal.message().into());
                shell.finish_team_dialog(form, message, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Adds the project of the New project form on sample data.
    pub(super) fn save_project_locally(
        &mut self,
        dialog: &NewProjectDialog,
        cx: &App,
    ) -> Result<(), TeamError> {
        let draft = dialog.draft(cx)?;
        self.model
            .teams_mut()
            .create_project(dialog.team, &draft.name)
            .map(|_| ())
    }
}

/// The PROJECTS header's New project control: opens the New project form for the team in view.
pub(super) fn new_project_button(team: TeamId, shell: &WeakEntity<Shell>) -> IconButton {
    let shell = shell.clone();
    IconButton::new("teams-new-project", IconName::Plus, "New project")
        .size(ButtonSize::Compact)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_new_project(team, window, cx));
        })
}

/// The New project form on screen.
pub(super) fn new_project_view(
    form: &NewProjectDialog,
    shell: &WeakEntity<Shell>,
    cx: &App,
) -> Dialog {
    let theme = *cx.theme();
    let helper = div()
        .text_style(TYPE_BODY_SM)
        .text_color(theme.palette.text.secondary)
        .child("A project holds the why. Its tasks hold the how.");
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(helper)
        .child(form.name.clone())
        .child(form.goal.clone());
    if form.workspaces {
        body = body.child(form.source_select.clone());
        if form.source == CodeSource::ExistingRepository {
            if !form.workspace_options.is_empty() {
                body = body.child(labeled_field(
                    "Workspaces project",
                    form.workspace_picker.clone(),
                    &theme,
                ));
            } else {
                body = body.child(
                    div()
                        .debug_selector(|| "new-project-no-workspaces".to_owned())
                        .text_style(TYPE_BODY_SM)
                        .text_color(theme.palette.text.tertiary)
                        .child("No Workspaces projects on this host yet"),
                );
            }
        }
    }
    let can_submit = !form.name.read(cx).text().trim().is_empty();
    let (on_action, on_dismiss) = (shell.clone(), shell.clone());
    let mut dialog = Dialog::new("new-project", "New project")
        .open(true)
        .child(body)
        .field(form.name.read(cx).focus_handle(cx))
        .action("Create project")
        .action_disabled(!can_submit)
        .on_action(move |_, cx| {
            let _ = on_action.update(cx, |shell, cx| shell.submit_team_dialog(cx));
        })
        .on_dismiss(move |_, cx| {
            let _ = on_dismiss.update(cx, |shell, cx| shell.close_team_dialog(cx));
        });
    if let Some(error) = form.error.clone() {
        dialog = dialog.error(error);
    }
    dialog
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{project, team};
    use crate::service::{Command, StoreUpdate, TeamCommand, TeamsRead};
    use crate::shell::service_tests::{click, draw, rig};
    use gpui::TestAppContext;
    use massorca_protocol::methods::projects::ProjectIcon;

    #[gpui::test]
    fn a_project_is_sent_with_its_goal_and_a_code_source_when_the_team_has_workspaces(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
        let mut record = team("t1", "Desarrollo");
        record.team.workspaces = true;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("the store listens");
        cx.run_until_parked();
        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_new_project(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        let (name, goal) = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::NewProject(form)) => (form.name.clone(), form.goal.clone()),
                other => panic!("the New project form should open, found {other:?}"),
            });
        name.update_in(cx, |field, window, cx| {
            field.set_text("Checkout", window, cx)
        });
        goal.update_in(cx, |field, window, cx| {
            field.set_text("Ship the cart", window, cx)
        });
        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddProject { params, .. })) = rig.script.next() else {
            panic!("the project goes to the service");
        };
        assert_eq!(
            (params.team.as_str(), params.name.as_str()),
            ("t1", "Checkout")
        );
        assert_eq!(params.goal.as_deref(), Some("Ship the cart"));
        assert_eq!(params.code_source, Some(CodeSource::ExistingRepository));
        assert_eq!(params.source_project, None);
    }

    #[gpui::test]
    fn workspaces_project_selector_filters_by_host_prefills_name_and_sends_source_project(
        cx: &mut TestAppContext,
    ) {
        let (mut rig, cx) = rig(cx, &[("ws-1", "alpha"), ("ws-2", "beta")]);
        let mut ws1 = project("ws-1", "alpha");
        ws1.path = "/repos/alpha".into();
        ws1.base_ref = Some("main".into());
        ws1.icon = Some(ProjectIcon::Emoji {
            emoji: "🚀".into()
        });
        let mut ws2 = project("ws-2", "beta");
        ws2.path = "/repos/beta".into();
        let mut internal = project("ws-teams", "bot-teams");
        internal.path = "/workspaces/bot-teams".into();
        rig.updates
            .send(StoreUpdate::Resync {
                projects: vec![ws1, ws2, internal],
                workspaces: Vec::new(),
            })
            .expect("store listens");
        let mut record = team("t1", "Desarrollo");
        record.team.workspaces = true;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_new_project(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        let selector = rig
            .shell
            .read_with(cx, |shell, _| match &shell.team_dialog {
                Some(TeamDialog::NewProject(form)) => {
                    let ids: Vec<&str> = form
                        .workspace_options
                        .iter()
                        .map(|opt| opt.id.as_str())
                        .collect();
                    assert_eq!(ids, vec!["ws-1", "ws-2"]);
                    form.workspace_picker.clone()
                }
                other => panic!("expected NewProject dialog, found {other:?}"),
            });

        selector.read_with(cx, |picker, _| {
            assert_eq!(picker.overlay_layer(), OverlayLayer::Dialog);
        });

        click(cx, "new-project-workspace-trigger");
        draw(cx);
        let search = selector.read_with(cx, |picker, _| picker.search_field().clone());
        search.update_in(cx, |field, window, cx| field.set_query("BETA", window, cx));
        draw(cx);
        selector.read_with(cx, |picker, _| {
            let labels: Vec<String> = picker
                .state()
                .rows()
                .iter()
                .filter_map(|row| match row {
                    massorca_ui::components::picker::PickerRow::Entry { label, .. } => {
                        Some(label.to_string())
                    }
                    massorca_ui::components::picker::PickerRow::Group(_) => None,
                })
                .collect();
            assert_eq!(labels, vec!["beta".to_owned()]);
        });
        click(cx, "picker-row-0");
        cx.run_until_parked();
        draw(cx);

        // Selecting a Workspaces project pre-fills Name when empty and sets source_project.
        rig.shell
            .read_with(cx, |shell, app| match &shell.team_dialog {
                Some(TeamDialog::NewProject(form)) => {
                    assert_eq!(form.name.read(app).text(), "beta");
                    assert_eq!(form.source_project.as_deref(), Some("ws-2"));
                }
                other => panic!("expected NewProject dialog, found {other:?}"),
            });

        rig.shell
            .update(cx, |shell, cx| shell.submit_team_dialog(cx));
        cx.run_until_parked();
        let Some(Command::Team(TeamCommand::AddProject { params, .. })) = rig.script.next() else {
            panic!("the project goes to the service");
        };
        assert_eq!(params.name, "beta");
        assert_eq!(params.source_project.as_deref(), Some("ws-2"));
        assert_eq!(params.code_source, Some(CodeSource::ExistingRepository));
    }

    #[gpui::test]
    fn empty_host_workspaces_shows_notice_and_host_filter_excludes_other_hosts(
        cx: &mut TestAppContext,
    ) {
        let (rig, cx) = rig(cx, &[]);
        let mut record = team("t1", "Desarrollo");
        record.team.workspaces = true;
        rig.updates
            .send(StoreUpdate::Teams(TeamsRead {
                number: 1,
                teams: Ok(vec![record]),
            }))
            .expect("store listens");
        cx.run_until_parked();

        rig.shell.update_in(cx, |shell, window, cx| {
            shell.open_new_project(TeamId(1), window, cx);
        });
        cx.run_until_parked();
        draw(cx);

        assert!(
            cx.debug_bounds("new-project-no-workspaces").is_some(),
            "empty Workspaces notice must render when the host has no Workspaces projects"
        );

        let mut store = StoreState::default();
        store.projects.push(project("ws-1", "alpha"));
        assert_eq!(host_workspace_projects(&store, LOCAL_HOST).len(), 1);
        assert!(host_workspace_projects(&store, "VPS").is_empty());
    }
}
