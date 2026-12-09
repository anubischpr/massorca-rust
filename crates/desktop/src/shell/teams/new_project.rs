//! The New project dialog of a team (pv96): a name, a goal and, in a team with Workspaces, the code's source
//! and an optional link to a Workspaces project on the team's host.

use std::path::Path;

use super::super::Shell;
use super::super::project_mark::project_mark;
use super::dialogs::{TeamDialog, labeled_field, watched_field};
use super::project::{CODE_CHOICES, code_index};
use crate::model::project_icon::ProjectGlyph;
use crate::model::service_view::LOCAL_HOST;
use crate::model::teams::{NewProject, ProjectDraft, TeamError, TeamId};
use crate::service::{ServiceHandle, StoreState};
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};
use massorca_protocol::methods::teams::{CodeSource, TeamProjectAddParams};
use massorca_ui::components::button::ButtonSize;
use massorca_ui::components::dialog::Dialog;
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::popover::{
    OverlayLayer, Popover, PopoverPlacement, PopoverVariant, PopoverWidth,
};
use massorca_ui::components::select::{SelectEvent, SelectView};
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::style::{FocusRing, StateFill, Surface};
use massorca_ui::tokens::{
    Color, RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BODY,
    TYPE_BODY_SM, TYPE_BODY_STRONG, TYPE_CAPTION,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled};

const CLEAR: Color = Color::rgba8(0, 0, 0, 0.0);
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

    fn matches_query(&self, query: &str) -> bool {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.name.to_lowercase().contains(&needle)
            || self.path.to_lowercase().contains(&needle)
            || self
                .base_ref
                .as_deref()
                .is_some_and(|base| base.to_lowercase().contains(&needle))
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum WorkspaceSelectorEvent {
    Selected(Option<WorkspaceProjectOption>),
}

/// Anchored selector (searchable when multiple projects exist) for a Workspaces project on the team's host.
#[derive(Debug)]
struct WorkspaceProjectSelector {
    options: Vec<WorkspaceProjectOption>,
    selected_id: Option<String>,
    open: bool,
    query: String,
    search: Entity<TextField>,
    trigger_focus: FocusHandle,
    _search_events: Subscription,
}

impl EventEmitter<WorkspaceSelectorEvent> for WorkspaceProjectSelector {}

impl WorkspaceProjectSelector {
    fn new(options: Vec<WorkspaceProjectOption>, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            TextField::new(cx)
                .placeholder("Search Workspaces projects")
                .leading_icon(IconName::Search)
                .clearable()
                .clear_when_filled()
                .search()
        });
        let search_events = cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| {
            if let TextFieldEvent::Changed = event {
                let next = this.search.read(cx).text().to_owned();
                if this.query != next {
                    this.query = next;
                    cx.notify();
                }
            }
        });
        Self {
            options,
            selected_id: None,
            open: false,
            query: String::new(),
            search,
            trigger_focus: cx.focus_handle(),
            _search_events: search_events,
        }
    }

    fn selected_option(&self) -> Option<&WorkspaceProjectOption> {
        let id = self.selected_id.as_deref()?;
        self.options.iter().find(|opt| opt.id == id)
    }

    fn filtered(&self) -> Vec<&WorkspaceProjectOption> {
        self.options
            .iter()
            .filter(|opt| opt.matches_query(&self.query))
            .collect()
    }

    fn open_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open || self.options.is_empty() {
            return;
        }
        self.open = true;
        self.query.clear();
        self.search
            .update(cx, |field, cx| field.set_text("", window, cx));
        if self.options.len() > 1 {
            let search_focus = self.search.read(cx).focus_handle(cx);
            window.focus(&search_focus, cx);
        }
        cx.notify();
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(cx);
        window.focus(&self.trigger_focus, cx);
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(window, cx);
        } else {
            self.open_popover(window, cx);
        }
    }

    fn choose(
        &mut self,
        option: Option<WorkspaceProjectOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_id = option.as_ref().map(|opt| opt.id.clone());
        cx.emit(WorkspaceSelectorEvent::Selected(option));
        self.close(window, cx);
    }
}

impl Render for WorkspaceProjectSelector {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let open = self.open;
        let selected = self.selected_option().cloned();
        let searchable = self.options.len() > 1;
        let trigger_focus = self.trigger_focus.clone().tab_stop(true);
        let fills = Surface::Overlay.fills(&theme);

        let mut trigger = div()
            .id("new-project-workspace-trigger")
            .debug_selector(|| "new-project-workspace-trigger".to_owned())
            .track_focus(&trigger_focus)
            .focus_ring(&theme)
            .role(Role::ComboBox)
            .aria_label("Workspaces project")
            .aria_expanded(open)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .min_h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .bg(p.surface.sunken)
            .border_color(if open {
                p.border.focus
            } else {
                p.border.strong
            })
            .when(open, |el| el.border_2())
            .when(!open, |el| el.border_1())
            .cursor_pointer()
            .state_fills(&theme, Surface::Raised)
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.toggle(window, cx);
            }));

        if let Some(opt) = selected {
            trigger = trigger.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .flex_1()
                    .min_w_0()
                    .child(project_mark(&opt.glyph))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_BODY)
                                    .text_color(p.text.primary)
                                    .child(opt.name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_style(TYPE_CAPTION)
                                    .text_color(p.text.tertiary)
                                    .child(opt.detail_line()),
                            ),
                    ),
            );
        } else {
            trigger = trigger.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_BODY)
                    .text_color(p.text.tertiary)
                    .child("Choose a Workspaces project (optional)"),
            );
        }
        trigger = trigger.child(
            Icon::new(IconName::ChevronsUpDown)
                .size(IconSize::Small)
                .color(if open { p.accent.fg } else { p.text.secondary }),
        );

        let filtered: Vec<WorkspaceProjectOption> = self.filtered().into_iter().cloned().collect();
        let mut list = div()
            .id("new-project-workspace-list")
            .debug_selector(|| "new-project-workspace-list".to_owned())
            .role(Role::ListBox)
            .aria_label("Workspaces projects")
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF));

        if self.query.trim().is_empty() {
            let none_selected = self.selected_id.is_none();
            list = list.child(
                div()
                    .id("new-project-workspace-none")
                    .debug_selector(|| "new-project-workspace-none".to_owned())
                    .role(Role::ListBoxOption)
                    .aria_selected(none_selected)
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .bg(if none_selected { fills.selected } else { CLEAR })
                    .hover(move |s| s.bg(fills.hover))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.choose(None, window, cx);
                    }))
                    .child(
                        div()
                            .text_style(TYPE_BODY_SM)
                            .text_color(p.text.secondary)
                            .child("None (do not link)"),
                    ),
            );
        }

        if filtered.is_empty() {
            list = list.child(
                div()
                    .id("new-project-workspace-empty")
                    .debug_selector(|| "new-project-workspace-empty".to_owned())
                    .px(px(SPACE_2))
                    .py(px(SPACE_2))
                    .text_style(TYPE_BODY_SM)
                    .text_color(p.text.tertiary)
                    .child("No matching Workspaces projects"),
            );
        } else {
            for (idx, opt) in filtered.into_iter().enumerate() {
                let is_selected = self.selected_id.as_deref() == Some(opt.id.as_str());
                let detail = opt.detail_line();
                let picked = opt.clone();
                list = list.child(
                    div()
                        .id(("new-project-workspace-option", idx))
                        .debug_selector(move || format!("new-project-workspace-option-{idx}"))
                        .role(Role::ListBoxOption)
                        .aria_label(opt.name.clone())
                        .aria_selected(is_selected)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_MD))
                        .bg(if is_selected { fills.selected } else { CLEAR })
                        .hover(move |s| s.bg(fills.hover))
                        .active(move |s| s.bg(fills.pressed))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.choose(Some(picked.clone()), window, cx);
                        }))
                        .child(project_mark(&opt.glyph))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_style(TYPE_BODY_STRONG)
                                        .text_color(p.text.primary)
                                        .child(opt.name),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_style(TYPE_CAPTION)
                                        .text_color(p.text.tertiary)
                                        .child(detail),
                                ),
                        )
                        .when(is_selected, |row| {
                            row.child(
                                Icon::new(IconName::Check)
                                    .size(IconSize::XSmall)
                                    .color(p.accent.fg),
                            )
                        }),
                );
            }
        }

        let dismiss = cx.entity().clone();
        let mut popover = Popover::new("new-project-workspace-popover", trigger)
            .open(open)
            .variant(if searchable {
                PopoverVariant::Picker
            } else {
                PopoverVariant::Form
            })
            .width(PopoverWidth::Large)
            .max_height(SELECTOR_POPOVER_MAX_HEIGHT)
            .placement(PopoverPlacement::Below)
            .layer(OverlayLayer::Dialog)
            .trigger_focus(self.trigger_focus.clone())
            .on_dismiss(move |_, cx| dismiss.update(cx, |this, cx| this.dismiss(cx)))
            .child(list);

        if searchable {
            let escape_view = cx.entity().clone();
            let search_wrap = div()
                .id("new-project-workspace-search-wrap")
                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        escape_view.update(cx, |this, cx| this.close(window, cx));
                        cx.stop_propagation();
                    }
                })
                .child(self.search.clone());
            popover = popover
                .initial_focus(self.search.read(cx).focus_handle(cx))
                .pinned(search_wrap);
        }
        popover
    }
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
    has_workspace_projects: bool,
    workspace_selector: Entity<WorkspaceProjectSelector>,
    source_project: Option<String>,
    pub(super) error: Option<SharedString>,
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
        let workspace_projects = host_workspace_projects(self.store.read(cx).state(), &team_host);
        let has_workspace_projects = !workspace_projects.is_empty();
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
        let workspace_selector = cx.new(|cx| WorkspaceProjectSelector::new(workspace_projects, cx));
        let workspace_events = cx.subscribe_in(
            &workspace_selector,
            window,
            |shell, _, event: &WorkspaceSelectorEvent, window, cx| match event {
                WorkspaceSelectorEvent::Selected(option) => {
                    shell.set_new_project_workspace(option.as_ref(), window, cx);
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
            has_workspace_projects,
            workspace_selector,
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
    fn set_new_project_workspace(
        &mut self,
        option: Option<&WorkspaceProjectOption>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(TeamDialog::NewProject(dialog)) = &mut self.team_dialog {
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
            if form.has_workspace_projects {
                body = body.child(labeled_field(
                    "Workspaces project",
                    form.workspace_selector.clone(),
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
                    assert!(form.has_workspace_projects);
                    form.workspace_selector.clone()
                }
                other => panic!("expected NewProject dialog, found {other:?}"),
            });
        selector.read_with(cx, |sel, _| {
            let ids: Vec<&str> = sel.options.iter().map(|opt| opt.id.as_str()).collect();
            assert_eq!(ids, vec!["ws-1", "ws-2"]);
        });

        click(cx, "new-project-workspace-trigger");
        draw(cx);
        let search = selector.read_with(cx, |sel, _| sel.search.clone());
        search.update_in(cx, |field, window, cx| field.set_text("BETA", window, cx));
        draw(cx);
        selector.read_with(cx, |sel, _| {
            assert_eq!(sel.filtered().len(), 1);
            assert_eq!(sel.filtered()[0].id, "ws-2");
        });
        click(cx, "new-project-workspace-option-0");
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
