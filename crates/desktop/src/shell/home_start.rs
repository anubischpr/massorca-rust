//! The start page with no workspace (D-AG-01, J3), where "+ Create" lands: the question, the placement card with
//! the host, project and branch, and the start composer with its agent pick and access chip. Send creates a
//! workspace in the project, named from the prompt, then starts the agent in it.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Subscription, WeakEntity, Window, div, px};
use massorca_protocol::codes;
use massorca_protocol::methods::git::branch::GitBranch;
use massorca_protocol::methods::projects::{Project, ProjectKind};
use massorca_ui::components::composer::Composer;
use massorca_ui::components::menu::{MenuEntry, MenuItem};
use massorca_ui::components::popover::{
    OverlayLayer, Popover, PopoverPlacement, PopoverVariant, PopoverWidth,
};
use massorca_ui::components::rose_logo::rose_logo;
use massorca_ui::components::switch::Switch;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};
use massorca_ui::components::tooltip::TooltipTrigger;
use massorca_ui::style::{StateFill, Surface};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_2, SPACE_3, SPACE_6,
    TYPE_BODY, TYPE_CAPTION, TYPE_HEADING,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use super::start_page::{profile_banner, project_title_link, refuse_send, starting_line};
use super::start_placement::{host_pill, off_pill, pill, pill_focus, pill_with, placement_card};
use super::workspace_dialogs::{MenuTarget, ProjectMenuChoice, project_menu};
use crate::model::home_start::{
    BranchPill, CHOOSE_A_PROJECT, FOLDER_NO_GIT_REASON, HOME_START, IN_PLACE_NOTE,
    NEW_WORKTREE_REASON, NO_PROJECT_NEEDS_SERVICE, NO_WORKTREE_REASON, NameOffers,
    WorkspaceDetails, branch_pill, create_params, folder_start_workspace, home_choice,
    home_start_params, in_place_branch_pill, name_is_derived, no_project_branch_pill,
    no_project_start_params, worktree_location_hint,
};
use crate::model::project_icon::ProjectGlyph;
use crate::model::regions::Region;
use crate::model::service_view::{LOCAL_HOST, is_teams_folder};
use crate::model::start_page::{StartMode, StartingSession, TERMINAL_NOTE};
use crate::model::workspace_flow::{NO_PROJECT_LABEL, ProjectChoice};
use crate::service::create_for_start;
use crate::service::{Refusal, StoreUpdate};

/// One local branch shown in the Home start branch popover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BranchOption {
    pub name: String,
    pub in_use: bool,
}

/// What the page draws, gathered by the shell for one frame.
pub(super) struct HomeFrame {
    pub composer: Entity<Composer>,
    pub shell: WeakEntity<Shell>,
    /// The project's name, "No project" when the person chose it, or `None` while there is none to create in.
    pub project: Option<String>,
    /// The chosen project's own mark; `None` draws the folder or no-project fallback.
    pub project_icon: Option<ProjectGlyph>,
    /// Whether "No project" is chosen: the title names no project, and the branch pill names no worktree.
    pub no_project: bool,
    /// The project's base branch, which a new worktree starts from when the branch menu names none.
    pub project_base: Option<String>,
    /// The project's workspaces root, where its new worktrees go; `None` with no project.
    pub workspaces_root: Option<String>,
    /// The start in flight from this page, shown under the composer.
    pub starting: Option<String>,
    pub mode: StartMode,
    /// The service refused because the data folder is not secured.
    pub profile_unsafe: bool,
    /// Whether the project is a folder, which has no worktree or branch.
    pub folder: bool,
    /// The branches the popover lists: the project's base until the service lists the project's branches.
    pub branches: Vec<BranchOption>,
    /// The branch popover's selection and whether it is open.
    pub details: HomeDetails,
    /// Whether the service registers a project's own checkout (`workspace-in-place/1`); without it the switch stays on.
    pub in_place_offered: bool,
}

/// The branch popover of the start page with no workspace (D-AG-01): whether it is open, the base the person picked,
/// and the search over the project's branches. Kept on the shell so a search survives redraws.
#[derive(Clone, Debug)]
pub(super) struct HomeDetails {
    pub branch_menu: bool,
    /// The branch the new worktree starts from, once picked; `None` takes the project's base.
    pub base: Option<String>,
    /// The existing local branch to check out (`existing_branch: true`), once picked.
    pub existing: Option<String>,
    /// Whether the "Use existing branch" switch is on.
    pub existing_branch: bool,
    /// Whether the "New worktree" switch is on; off, Send registers the project's own checkout (`workspace-in-place/1`).
    pub new_worktree: bool,
    /// The branches a workspace of the project listed, with the project they belong to.
    pub listed: Option<(String, Vec<GitBranch>)>,
    pub search: Entity<TextField>,
    /// Redraws the popover as the search changes.
    _search_events: Rc<Subscription>,
}

impl HomeDetails {
    /// The popover starts closed, with no base picked and an empty search.
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let search = cx.new(|cx| TextField::new(cx).placeholder("Search branches").pill());
        let events = cx.subscribe(&search, |_, _, event: &TextFieldEvent, cx| {
            if matches!(event, TextFieldEvent::Changed) {
                cx.notify();
            }
        });
        Self {
            branch_menu: false,
            base: None,
            existing: None,
            existing_branch: false,
            new_worktree: true,
            listed: None,
            search,
            _search_events: Rc::new(events),
        }
    }

    /// Clears branch choices when the Home project changes so one repository's branch never carries into another.
    pub(super) fn reset_for_project(&mut self) {
        self.base = None;
        self.existing = None;
        self.existing_branch = false;
    }

    /// What Send reads from the popover: the base or existing branch picked. The name comes from the prompt.
    fn values(&self) -> WorkspaceDetails {
        let base = if self.existing_branch {
            self.existing.clone()
        } else {
            self.base.clone()
        };
        WorkspaceDetails {
            name: String::new(),
            base: base.unwrap_or_default(),
            existing_branch: self.existing_branch,
            in_place: !self.new_worktree,
        }
    }
}

/// The project menu of this page: the shared rows. "No project" is chosen only once the service can start an agent
/// without a workspace (A95); until then it is off with its reason, and its row stands for nothing.
pub(super) fn home_project_menu(
    projects: &[Project],
    chosen: Option<&ProjectChoice>,
    no_project_offered: bool,
) -> (Vec<MenuEntry>, Vec<Option<ProjectMenuChoice>>) {
    let (mut entries, mut choices) = project_menu(projects, chosen);
    if no_project_offered {
        return (entries, choices);
    }
    for (entry, choice) in entries.iter_mut().zip(choices.iter_mut()) {
        if *choice == Some(ProjectMenuChoice::Project(ProjectChoice::NoProject)) {
            *entry = MenuItem::new(NO_PROJECT_LABEL)
                .icon(IconName::FolderX)
                .disabled(NO_PROJECT_NEEDS_SERVICE)
                .into();
            *choice = None;
        }
    }
    (entries, choices)
}

/// The page, centred in the Canvas.
pub(super) fn home_page(frame: HomeFrame, window: &mut Window, cx: &mut App) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let title = {
        let shell = frame.shell.clone();
        let heading = div()
            .debug_selector(|| "home-start-title".to_owned())
            .flex()
            .flex_row()
            .flex_wrap()
            .justify_center()
            .text_style(TYPE_HEADING)
            .text_color(p.text.primary);
        match frame.project.clone() {
            Some(name) if !frame.no_project => heading
                .child("What should we work on in ")
                .child(project_title_link(
                    "home-start-project-link",
                    name,
                    &theme,
                    move |window, cx| {
                        let _ =
                            shell.update(cx, |shell, cx| shell.open_home_project_menu(window, cx));
                    },
                ))
                .child("?"),
            _ => heading.child("What should we work on?"),
        }
    };
    let labels = if frame.no_project {
        no_project_branch_pill()
    } else if frame.folder {
        BranchPill {
            label: "No Git".to_owned(),
            detail: "folder".to_owned(),
        }
    } else if !frame.details.new_worktree {
        in_place_branch_pill()
    } else {
        branch_pill(&frame.details.values(), frame.project_base.as_deref())
    };
    let host = host_pill(
        "home-start-host",
        LOCAL_HOST,
        &theme,
        pill_focus("home-start-host", window, cx),
    );
    let project = {
        let shell = frame.shell.clone();
        let leading = match frame.project_icon.as_ref() {
            Some(icon) => div()
                .debug_selector(|| "home-start-project-mark".to_owned())
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .child(super::project_mark::project_mark(icon))
                .into_any_element(),
            None => Icon::new(if frame.no_project {
                IconName::FolderX
            } else {
                IconName::Folder
            })
            .size(IconSize::Small)
            .color(p.text.secondary)
            .into_any_element(),
        };
        pill_with(
            "home-start-project",
            leading,
            frame
                .project
                .clone()
                .unwrap_or_else(|| CHOOSE_A_PROJECT.to_owned()),
            None,
            true,
            &theme,
            pill_focus("home-start-project", window, cx),
        )
        .on_click(move |_, window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_home_project_menu(window, cx));
        })
    };
    let branch = {
        let shell = frame.shell.clone();
        let off = frame.no_project || frame.folder;
        let focus = pill_focus("home-start-branch", window, cx);
        let trigger = if off {
            // Off with "No project" or a folder: the pill names why on hover and on keyboard focus.
            let reason = if frame.folder {
                FOLDER_NO_GIT_REASON
            } else {
                NO_WORKTREE_REASON
            };
            off_pill(
                "home-start-branch",
                IconName::GitBranch,
                labels.label,
                Some(labels.detail),
                reason,
                &theme,
                focus,
            )
            .into_any_element()
        } else {
            pill(
                "home-start-branch",
                IconName::GitBranch,
                labels.label,
                Some(labels.detail),
                true,
                &theme,
                focus,
            )
            .on_click(move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| shell.toggle_branch_menu(cx));
            })
            .into_any_element()
        };
        let (pinned, body) = branch_popover(&frame, &theme, cx);
        let dismiss = frame.shell.clone();
        Popover::new("home-start-branch-menu", trigger)
            .open(frame.details.branch_menu && !off)
            .variant(PopoverVariant::Form)
            .width(PopoverWidth::Medium)
            .placement(PopoverPlacement::Below)
            .layer(OverlayLayer::Dialog)
            .pinned(pinned)
            .child(body)
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |shell, cx| shell.close_branch_menu(cx));
            })
    };
    let placement = placement_card(host, project, branch, &theme);
    let stack = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(placement)
                .child(frame.composer.clone()),
        )
        .when(frame.mode == StartMode::Terminal, |column| {
            column.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(TERMINAL_NOTE),
            )
        })
        .when_some(frame.starting.clone(), |column, status| {
            column.child(starting_line(status, &theme))
        });
    div()
        .debug_selector(|| "home-start-column".to_owned())
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .flex()
        .flex_col()
        .gap(px(SPACE_6))
        .child(div().flex().justify_center().child(rose_logo()))
        .child(title)
        .when(frame.profile_unsafe, |column| {
            column.child(profile_banner())
        })
        .child(stack)
        .into_any_element()
}

/// The branch popover (D-AG-01): its switches, captions and search stay pinned while only the branch list scrolls.
fn branch_popover(frame: &HomeFrame, theme: &Theme, cx: &App) -> (AnyElement, AnyElement) {
    let (details, branches) = (&frame.details, frame.branches.as_slice());
    let project_base = frame.project_base.as_deref();
    let (shell, in_place_offered) = (frame.shell.clone(), frame.in_place_offered);
    let location = frame
        .workspaces_root
        .as_deref()
        .and_then(worktree_location_hint);
    let p = &theme.palette;
    let query = details.search.read(cx).text().to_lowercase();
    let existing_mode = details.existing_branch;
    let picked = if existing_mode {
        details.existing.clone()
    } else {
        details
            .base
            .clone()
            .or_else(|| project_base.map(str::to_owned))
    };
    let current = if existing_mode {
        picked
            .as_deref()
            .map(|branch| format!("Branch: {branch}"))
            .unwrap_or_else(|| "Choose an existing local branch.".to_owned())
    } else {
        format!(
            "Branch: {}",
            picked
                .clone()
                .unwrap_or_else(|| "the default branch".to_owned())
        )
    };
    let in_place = !details.new_worktree;
    let switch_shell = shell.clone();
    let switch = Switch::new("home-start-new-worktree", details.new_worktree)
        .label("New worktree")
        .disabled(!in_place_offered)
        .on_change(move |on, _, cx| {
            let _ = switch_shell.update(cx, |shell, cx| shell.set_new_worktree(on, cx));
        });
    // Until the service registers a project's own checkout the switch stays on, disabled, with its reason.
    let switch = if in_place_offered {
        switch.into_any_element()
    } else {
        TooltipTrigger::new(
            "home-start-new-worktree-reason",
            NEW_WORKTREE_REASON,
            switch,
        )
        .into_any_element()
    };
    let existing_shell = shell.clone();
    let existing_switch = Switch::new("home-start-existing-branch", existing_mode)
        .label("Use existing branch")
        .on_change(move |on, _, cx| {
            let _ = existing_shell.update(cx, |shell, cx| shell.set_home_existing_mode(on, cx));
        });
    let filtered: Vec<&BranchOption> = branches
        .iter()
        .filter(|branch| query.is_empty() || branch.name.to_lowercase().contains(&query))
        .collect();
    let rows = filtered.iter().enumerate().map(|(index, option)| {
        let shell = shell.clone();
        let value = option.name.clone();
        let chosen = picked.as_deref() == Some(option.name.as_str());
        let row = format!("home-start-branch-row-{index}");
        let base_row = div()
            .id(row.clone())
            .debug_selector(move || row.clone())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_MD))
            .text_style(TYPE_BODY);
        if option.in_use {
            base_row
                .text_color(p.text.disabled)
                .child(option.name.clone())
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child("checked out"),
                )
        } else {
            base_row
                .text_color(p.text.primary)
                .state_fills(theme, Surface::Overlay)
                .child(option.name.clone())
                .when(chosen, |row| {
                    row.child(
                        Icon::new(IconName::Check)
                            .size(IconSize::Small)
                            .color(p.accent.fg),
                    )
                })
                .on_click(move |_, _, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if existing_mode {
                            shell.set_home_existing_branch(Some(value.clone()), cx);
                        } else {
                            shell.set_home_base(Some(value.clone()), cx);
                        }
                    });
                })
        }
    });
    let empty_existing = existing_mode && filtered.is_empty();
    let pinned = div()
        .debug_selector(|| "home-start-branch-popover".to_owned())
        .w_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_3))
        .child(
            div()
                .debug_selector(|| "home-start-new-worktree".to_owned())
                .child(switch),
        )
        .when(in_place, |column| {
            column.child(
                div()
                    .text_style(TYPE_CAPTION)
                    .text_color(p.text.secondary)
                    .child(IN_PLACE_NOTE),
            )
        })
        .when(!in_place, |column| {
            column
                .child(
                    div()
                        .debug_selector(|| "home-start-existing-branch".to_owned())
                        .child(existing_switch),
                )
                .child(
                    div()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.secondary)
                        .child(current),
                )
                .when_some(location, |column, hint| {
                    column.child(
                        div()
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(hint),
                    )
                })
                .child(details.search.clone())
        })
        .into_any_element();
    let body = if in_place {
        div().into_any_element()
    } else {
        div()
            .debug_selector(|| "home-start-branch-list".to_owned())
            .flex()
            .flex_col()
            .when(empty_existing, |list| {
                list.child(
                    div()
                        .px(px(SPACE_2))
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child("No local branches found."),
                )
            })
            .children(rows)
            .into_any_element()
    };
    (pinned, body)
}

impl Shell {
    /// "+ Create": the start page with no workspace, its composer focused (D-AG-01).
    pub(super) fn open_create_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.model.close_session();
        self.model.select_workspace(None);
        self.model.close_region(Region::WorkPanel);
        let composer = self.start_composer(HOME_START, cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Opens the `+ Create` composer with `project_id` preselected, for project actions and "New chat".
    pub(super) fn open_create_start_for_project(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = ProjectChoice::Project(project_id);
        // The branch choices belong to a project: keep them when the same project is reopened.
        if self.home_project.as_ref() != Some(&next) {
            self.home_details.reset_for_project();
        }
        self.home_project = Some(next);
        self.home_details.branch_menu = false;
        self.open_create_start(window, cx);
    }

    /// "New chat" (title bar): opens the `+ Create` (`HOME_START`) composer with the current workspace's project
    /// preselected and `StartMode::Chat` active when offered by the picked agent.
    pub(super) fn open_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let project_id = self.model.current_workspace().and_then(|workspace_id| {
            let state = self.store.read(cx).state();
            let workspace = state.workspace(workspace_id)?;
            state
                .projects
                .iter()
                .any(|project| {
                    project.id == workspace.project_id && !is_teams_folder(&project.path)
                })
                .then(|| workspace.project_id.clone())
        });
        if let Some(project_id) = project_id {
            self.open_create_start_for_project(project_id, window, cx);
        } else {
            self.open_create_start(window, cx);
        }
        if self.chat_availability(HOME_START, cx).is_available() {
            self.set_start_mode(HOME_START, StartMode::Chat, cx);
        }
    }

    /// Opens or closes the branch pill's menu. It starts closed.
    pub(super) fn toggle_branch_menu(&mut self, cx: &mut Context<Self>) {
        self.home_details.branch_menu = !self.home_details.branch_menu;
        if self.home_details.branch_menu {
            self.list_home_branches(cx);
        }
        cx.notify();
    }

    /// Closes the branch pill's menu on a click outside it or Escape.
    pub(super) fn close_branch_menu(&mut self, cx: &mut Context<Self>) {
        self.home_details.branch_menu = false;
        cx.notify();
    }

    /// Lists the project's local branches for the popover: through the project's own checkout when the service offers
    /// `git-project-branches/1`, else through any workspace of the project, since branches belong to the repository.
    fn list_home_branches(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(ProjectChoice::Project(project)) = home_choice(
            &self.store.read(cx).state().projects,
            self.home_project.as_ref(),
        ) else {
            return;
        };
        let by_project = self.store.read(cx).state().git_project_branches;
        let workspace = self
            .store
            .read(cx)
            .state()
            .workspaces
            .iter()
            .find(|workspace| workspace.project_id == project)
            .map(|workspace| workspace.id.clone());
        if !by_project && workspace.is_none() {
            return;
        }
        cx.spawn(async move |shell, cx| {
            let names = match workspace {
                Some(workspace) if !by_project => service.git_branches(workspace).await,
                _ => service.git_project_branches(project.clone()).await,
            };
            if let Ok(names) = names {
                let _ = shell.update(cx, |shell, cx| {
                    shell.home_details.listed = Some((project, names));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The branches the popover lists: in New branch mode, the project's base first then listed branches; in Existing
    /// branch mode, the listed local branches with `in_use` marking branches already checked out in a worktree.
    fn home_branch_list(&self, project_base: Option<&str>, cx: &App) -> Vec<BranchOption> {
        let chosen = match home_choice(
            &self.store.read(cx).state().projects,
            self.home_project.as_ref(),
        ) {
            Some(ProjectChoice::Project(id)) => Some(id),
            _ => None,
        };
        let listed: &[GitBranch] = match (&self.home_details.listed, chosen) {
            (Some((id, names)), Some(chosen)) if *id == chosen => names.as_slice(),
            _ => &[],
        };
        if self.home_details.existing_branch {
            return listed
                .iter()
                .map(|branch| BranchOption {
                    name: branch.name.clone(),
                    in_use: branch.current || branch.checked_out_elsewhere,
                })
                .collect();
        }
        let mut branches: Vec<BranchOption> = project_base
            .map(|name| BranchOption {
                name: name.to_owned(),
                in_use: false,
            })
            .into_iter()
            .collect();
        for branch in listed {
            if !branches.iter().any(|item| item.name == branch.name) {
                branches.push(BranchOption {
                    name: branch.name.clone(),
                    in_use: false,
                });
            }
        }
        branches
    }

    /// Picks the branch the new worktree starts from and closes the popover; `None` takes the project's base.
    pub(super) fn set_home_base(&mut self, base: Option<String>, cx: &mut Context<Self>) {
        self.home_details.base = base;
        self.home_details.existing_branch = false;
        self.home_details.branch_menu = false;
        cx.notify();
    }

    /// Picks an existing local branch to check out in a new worktree and closes the popover.
    pub(super) fn set_home_existing_branch(
        &mut self,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.home_details.existing = branch;
        self.home_details.existing_branch = true;
        self.home_details.branch_menu = false;
        cx.notify();
    }

    /// Toggles "Use existing branch" inside the popover and refreshes local branches when opening existing mode.
    pub(super) fn set_home_existing_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.home_details.existing_branch = on;
        if on {
            self.list_home_branches(cx);
        }
        cx.notify();
    }

    /// Turns the "New worktree" switch on or off, and keeps the popover open: off, Send registers the project's checkout.
    pub(super) fn set_new_worktree(&mut self, on: bool, cx: &mut Context<Self>) {
        self.home_details.new_worktree = on;
        cx.notify();
    }

    /// The page's frame while the Canvas shows it; sample data has no service to start with.
    pub(super) fn home_frame(&mut self, cx: &mut Context<Self>) -> Option<HomeFrame> {
        self.service.as_ref()?;
        let composer = self.start_composer(HOME_START, cx);
        let (project, project_icon, project_base, workspaces_root, no_project, folder) = {
            let projects = &self.store.read(cx).state().projects;
            match home_choice(projects, self.home_project.as_ref()) {
                Some(ProjectChoice::NoProject) => (
                    Some(NO_PROJECT_LABEL.to_owned()),
                    None,
                    None,
                    None,
                    true,
                    false,
                ),
                Some(ProjectChoice::Project(id)) => match projects.iter().find(|p| p.id == id) {
                    Some(project) => (
                        Some(project.name.clone()),
                        Some(ProjectGlyph::of(project.icon.as_ref())),
                        project.base_ref.clone(),
                        Some(project.workspaces_root.clone()),
                        false,
                        matches!(project.kind, ProjectKind::Folder),
                    ),
                    None => (None, None, None, None, false, false),
                },
                None => (None, None, None, None, false, false),
            }
        };
        let branches = self.home_branch_list(project_base.as_deref(), cx);
        let starting = self
            .start_pending
            .as_ref()
            .filter(|pending| pending.workspace == HOME_START)
            .map(StartingSession::status);
        Some(HomeFrame {
            shell: cx.entity().downgrade(),
            project,
            project_icon,
            no_project,
            project_base,
            workspaces_root,
            starting,
            mode: self.start_mode(HOME_START, cx),
            profile_unsafe: self.profile_unsafe,
            folder,
            branches,
            details: self.home_details.clone(),
            in_place_offered: self.store.read(cx).state().workspace_in_place,
            composer,
        })
    }

    /// The project pill's menu, with the page's choice checked. It opens where the pointer is.
    pub(super) fn open_home_project_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (projects, offered) = {
            let state = self.store.read(cx).state();
            (state.projects.clone(), state.agent_no_project)
        };
        let chosen = home_choice(&projects, self.home_project.as_ref());
        let (entries, choices) = home_project_menu(&projects, chosen.as_ref(), offered);
        self.open_menu(
            entries,
            MenuTarget::HomeProject(choices),
            OverlayLayer::Dialog,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Send: with a project, `workspace.create` in it and then `agent.start` in the new workspace; with "No project",
    /// `agent.start` alone. The chosen kind and mode go with it. A refusal gives the prompt back with the service's
    /// sentence.
    pub(super) fn start_from_home(
        &mut self,
        prompt: &str,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.service.clone() else {
            return;
        };
        let Some(choice) = home_choice(
            &self.store.read(cx).state().projects,
            self.home_project.as_ref(),
        ) else {
            return;
        };
        let (kind, permission_mode) = match self.chosen_start(&composer, cx) {
            Ok(chosen) => chosen,
            Err(refusal) => return refuse_send(prompt, &composer, refusal, cx),
        };
        let mut details = self.home_details.values();
        // The switch is off only where the service registers the project's own checkout (`workspace-in-place/1`).
        details.in_place &= self.store.read(cx).state().workspace_in_place;
        let existing_folder = match &choice {
            ProjectChoice::Project(id) => {
                let state = self.store.read(cx).state();
                state
                    .projects
                    .iter()
                    .find(|project| &project.id == id)
                    .and_then(|project| folder_start_workspace(project, &state.workspaces))
                    .map(|workspace| (workspace.id.clone(), PathBuf::from(&workspace.path)))
            }
            ProjectChoice::NoProject => None,
        };
        if matches!(choice, ProjectChoice::Project(_))
            && existing_folder.is_none()
            && !details.in_place
            && details.existing_branch
            && details.base.trim().is_empty()
        {
            return refuse_send(
                prompt,
                &composer,
                "Choose a local branch or turn off Use existing branch.".to_owned(),
                cx,
            );
        }
        let chat = self.start_mode(HOME_START, cx) == StartMode::Chat;
        let pending_attachments = self.take_pending_start_attachments(HOME_START);
        if !pending_attachments.is_empty() {
            composer.update(cx, |composer, cx| composer.set_attachments(Vec::new(), cx));
        }
        self.start_pending = Some(StartingSession {
            workspace: HOME_START.to_owned(),
            kind_name: kind.name,
        });
        let options = self.chosen_options(&composer, cx);
        let grid = self.start_grid(cx);
        // A name derived from the prompt may be made unique by the service; a typed name is never changed.
        let derived = name_is_derived(&details);
        let offers = {
            let state = self.store.read(cx).state();
            NameOffers {
                unique_name: state.workspace_unique_name,
                rename: state.workspace_rename,
            }
        };
        let prompt = prompt.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let answer = match choice {
                ProjectChoice::NoProject => {
                    let staged = if pending_attachments.is_empty() {
                        Ok(Vec::new())
                    } else {
                        super::composer_attachments::stage_attachments_into_or_fallback(
                            &pending_attachments,
                            None,
                        )
                        .map_err(|message| Refusal::Failed {
                            code: codes::REQUEST_INVALID_PARAMS.to_owned(),
                            message,
                        })
                    };
                    match staged {
                        Ok(attachments) => {
                            let params = no_project_start_params(
                                &kind.id,
                                &prompt,
                                permission_mode,
                                options,
                                grid,
                            );
                            service
                                .start_session_with_attachments(params, attachments, chat)
                                .await
                        }
                        Err(refusal) => Err(refusal),
                    }
                }
                ProjectChoice::Project(project) => {
                    let started = match existing_folder {
                        Some(found) => Ok(found),
                        None => create_for_start(
                            &service,
                            create_params(&project, &prompt, &details, offers),
                            derived,
                        )
                        .await
                        .map(|workspace| (workspace.id, PathBuf::from(workspace.path))),
                    };
                    match started {
                        Ok((workspace, workspace_root)) => {
                            let _ = shell.update(cx, |shell, cx| {
                                shell.remember_chosen_kind(&workspace, &kind.id, cx);
                            });
                            let staged = if pending_attachments.is_empty() {
                                Ok(Vec::new())
                            } else {
                                Shell::stage_pending_attachments_into(
                                    &pending_attachments,
                                    &workspace_root,
                                )
                                .map_err(|message| {
                                    Refusal::Failed {
                                        code: codes::REQUEST_INVALID_PARAMS.to_owned(),
                                        message,
                                    }
                                })
                            };
                            match staged {
                                Ok(attachments) => {
                                    let params = home_start_params(
                                        &workspace,
                                        &kind.id,
                                        &prompt,
                                        permission_mode,
                                        options,
                                        grid,
                                    );
                                    service
                                        .start_session_with_attachments(params, attachments, chat)
                                        .await
                                }
                                Err(refusal) => Err(refusal),
                            }
                        }
                        Err(refusal) => Err(refusal),
                    }
                }
            };
            let _ = shell.update(cx, |shell, cx| {
                if answer.is_err() && !pending_attachments.is_empty() {
                    shell.restore_pending_start_attachments(
                        HOME_START,
                        pending_attachments,
                        &composer,
                        cx,
                    );
                }
                shell.finish_start(&prompt, composer, answer, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Keeps the agent kind chosen for a workspace this app created, until its first session replaces its row (A97).
    pub(super) fn remember_chosen_kind(
        &mut self,
        workspace: &str,
        kind: &str,
        cx: &mut Context<Self>,
    ) {
        let update = StoreUpdate::WorkspaceKindChosen {
            workspace: workspace.to_owned(),
            kind: kind.to_owned(),
        };
        self.store
            .update(cx, |store, cx| store.apply(vec![update], cx));
    }
}
