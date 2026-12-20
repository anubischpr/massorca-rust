//! The start page with no workspace (D-AG-01, J3), where "+ Create" lands: the question, the placement card with
//! the host, project and branch, and the start composer with its agent pick and access chip. Send creates a
//! workspace in the project, named from the prompt, then starts the agent in it.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Entity, FocusHandle, Focusable, KeyDownEvent, Pixels, Point,
    Role, Subscription, WeakEntity, Window, div, point, px, size,
};
use massorca_protocol::codes;
use massorca_protocol::methods::git::branch::GitBranch;
use massorca_protocol::methods::projects::{Project, ProjectKind};
use massorca_ui::components::composer::Composer;
use massorca_ui::components::menu::{MenuEntry, MenuItem, SUBMENU_HOVER_DELAY_MS};
use massorca_ui::components::popover::{
    BODY_MAX_HEIGHT, OverlayLayer, Popover, PopoverPlacement, PopoverVariant, PopoverWidth,
};
use massorca_ui::components::rose_logo::rose_logo;
use massorca_ui::components::switch::Switch;
use massorca_ui::components::text_field::{self, TextField, TextFieldEvent};
use massorca_ui::components::tooltip::TooltipTrigger;
use massorca_ui::style::{FocusRing, StateFill, Surface};
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_READING, RADIUS_MD, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_3,
    SPACE_6, TYPE_BODY, TYPE_CAPTION, TYPE_HEADING, TYPE_LABEL, TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, Icon, IconName, IconSize, TextStyled, Theme};

use super::Shell;
use super::start_page::{profile_banner, project_title_link, refuse_send, starting_line};
use super::start_placement::{host_pill, off_pill, pill, pill_focus, pill_with, placement_card};
use super::workspace_dialogs::{MenuTarget, ProjectMenuChoice, project_menu};
use crate::model::home_start::{
    ADDITIONAL_SETTINGS_TITLE, BRANCHES_SECTION_LABEL, BranchPill, CHOOSE_A_PROJECT,
    FOLDER_NO_GIT_REASON, HOME_START, IN_PLACE_NOTE, NEW_WORKTREE_REASON, NO_PROJECT_NEEDS_SERVICE,
    NO_WORKTREE_REASON, NameOffers, WorkspaceDetails, branch_pill, branch_row_value,
    branch_search_placeholder, create_params, folder_start_workspace, home_choice,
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

/// One local branch shown in the Home start branch submenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BranchOption {
    pub name: String,
    pub in_use: bool,
    pub secondary: Option<String>,
}

/// Painted bounds of the branch submenu's pinned header and scrolling body, so clicks inside the
/// submenu are not treated as outside clicks by the first-level settings popover.
#[derive(Clone, Debug, Default)]
struct SubmenuBounds {
    pinned: Rc<Cell<Option<Bounds<Pixels>>>>,
    body: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl SubmenuBounds {
    fn clear(&self) {
        self.pinned.set(None);
        self.body.set(None);
    }

    fn contains(&self, position: Point<Pixels>) -> bool {
        submenu_panel_bounds(self.pinned.get(), self.body.get())
            .is_some_and(|bounds| bounds.contains(&position))
    }
}

/// Outer bounds of the submenu popover panel reconstructed from its pinned header and body.
fn submenu_panel_bounds(
    pinned: Option<Bounds<Pixels>>,
    body: Option<Bounds<Pixels>>,
) -> Option<Bounds<Pixels>> {
    let pinned = pinned?;
    let pad = px(SPACE_3 + 1.0);
    let body_height = body
        .map(|bounds| bounds.size.height.min(px(BODY_MAX_HEIGHT)))
        .unwrap_or_else(|| px(0.));
    let left = pinned.origin.x - pad;
    let top = pinned.origin.y - pad;
    let width = pinned.size.width + pad * 2.0;
    let height = pinned.size.height + px(SPACE_2) + body_height + pad * 2.0;
    Some(Bounds {
        origin: point(left, top),
        size: size(width, height),
    })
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

/// The branch settings menu and its branch submenu on the start page with no workspace (D-AG-01):
/// whether each panel is open, the branch picked, and the search over the project's branches. Kept
/// on the shell so choices and search survive redraws.
#[derive(Clone, Debug)]
pub(super) struct HomeDetails {
    pub branch_menu: bool,
    /// Whether the Branch submenu beside the first-level settings menu is open.
    pub branch_submenu: bool,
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
    /// The placeholder currently installed on `search`.
    search_placeholder: String,
    /// Set when the project changed so `search` is rebuilt empty for the new project.
    search_dirty: bool,
    /// Focus handle of the branch pill in the placement card; Escape returns focus here.
    pub pill_focus: FocusHandle,
    /// Focus handle of the first-level menu panel (used when `New worktree` is off).
    pub menu_focus: FocusHandle,
    /// Focus handle of the Branch row inside the first-level menu; submenu Escape/Left return here.
    pub branch_row_focus: FocusHandle,
    /// Cancels a pending hover-open timer on the Branch row when the pointer leaves or closes.
    hover_token: Rc<Cell<u64>>,
    /// Painted bounds of the submenu panel so clicks inside it never dismiss the outer menu.
    submenu_bounds: SubmenuBounds,
    /// Redraws the submenu as the search changes.
    _search_events: Rc<Subscription>,
}

fn build_branch_search(
    placeholder: String,
    initial_text: &str,
    cx: &mut Context<Shell>,
) -> (Entity<TextField>, Rc<Subscription>) {
    let search = cx.new(|cx| {
        TextField::new(cx)
            .placeholder(placeholder)
            .leading_icon(IconName::Search)
            .clearable()
            .clear_when_filled()
            .search()
            .with_text(initial_text)
    });
    let events = cx.subscribe(&search, |_, _, event: &TextFieldEvent, cx| {
        if matches!(event, TextFieldEvent::Changed) {
            cx.notify();
        }
    });
    (search, Rc::new(events))
}

impl HomeDetails {
    /// Both panels start closed, with no base picked and an empty search.
    pub(super) fn new(cx: &mut Context<Shell>) -> Self {
        let placeholder = branch_search_placeholder(None);
        let (search, events) = build_branch_search(placeholder.clone(), "", cx);
        Self {
            branch_menu: false,
            branch_submenu: false,
            base: None,
            existing: None,
            existing_branch: false,
            new_worktree: true,
            listed: None,
            search,
            search_placeholder: placeholder,
            search_dirty: false,
            pill_focus: cx.focus_handle().tab_stop(true),
            menu_focus: cx.focus_handle(),
            branch_row_focus: cx.focus_handle().tab_stop(true),
            hover_token: Rc::new(Cell::new(0)),
            submenu_bounds: SubmenuBounds::default(),
            _search_events: events,
        }
    }

    /// Clears branch choices when the Home project changes so one repository's branch never carries into another.
    pub(super) fn reset_for_project(&mut self) {
        self.base = None;
        self.existing = None;
        self.existing_branch = false;
        self.branch_submenu = false;
        self.search_dirty = true;
        self.cancel_hover();
        self.submenu_bounds.clear();
    }

    /// Keeps the submenu search placeholder aligned with the active project name.
    pub(super) fn sync_search(
        &mut self,
        project_name: Option<&str>,
        no_project: bool,
        cx: &mut Context<Shell>,
    ) {
        let wanted = branch_search_placeholder((!no_project).then_some(project_name).flatten());
        if !self.search_dirty && self.search_placeholder == wanted {
            return;
        }
        let preserved = if self.search_dirty {
            String::new()
        } else {
            self.search.read(cx).text().to_owned()
        };
        let (search, events) = build_branch_search(wanted.clone(), &preserved, cx);
        self.search = search;
        self._search_events = events;
        self.search_placeholder = wanted;
        self.search_dirty = false;
    }

    /// The placeholder currently configured on the branch search field.
    #[cfg(test)]
    pub(super) fn search_placeholder(&self) -> &str {
        &self.search_placeholder
    }

    /// Advances the hover token so any pending submenu hover-open timer is ignored.
    fn cancel_hover(&self) {
        self.hover_token.set(self.hover_token.get().wrapping_add(1));
    }

    /// Starts a new hover intent and returns its token.
    fn next_hover_token(&self) -> u64 {
        let next = self.hover_token.get().wrapping_add(1);
        self.hover_token.set(next);
        next
    }

    /// What Send reads from the popover: the base or existing branch picked. The name comes from the prompt.
    pub(super) fn values(&self) -> WorkspaceDetails {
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
        let key_shell = frame.shell.clone();
        let off = frame.no_project || frame.folder;
        let focus = frame.details.pill_focus.clone();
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
                focus.clone(),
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
                focus.clone(),
            )
            .on_click(move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| shell.toggle_branch_menu(cx));
            })
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    let _ = key_shell.update(cx, |shell, cx| shell.toggle_branch_menu(cx));
                }
            })
            .into_any_element()
        };
        let initial_focus = if frame.details.new_worktree {
            frame.details.branch_row_focus.clone()
        } else {
            frame.details.menu_focus.clone()
        };
        let menu = branch_settings_menu(&frame, &theme, cx);
        let dismiss = frame.shell.clone();
        Popover::new("home-start-branch-menu", trigger)
            .open(frame.details.branch_menu && !off)
            .variant(PopoverVariant::Form)
            .width(PopoverWidth::Small)
            .placement(PopoverPlacement::Below)
            .layer(OverlayLayer::Dialog)
            .trigger_focus(focus)
            .initial_focus(initial_focus)
            .child(menu)
            .on_dismiss(move |window, cx| {
                let pointer = window.mouse_position();
                let _ = dismiss.update(cx, |shell, cx| shell.dismiss_branch_menu(pointer, cx));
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

/// The first-level "Additional settings" menu (D-AG-01): compact switches, secondary worktree note,
/// and the "Branch" row that anchors the searchable branch submenu beside it.
fn branch_settings_menu(frame: &HomeFrame, theme: &Theme, cx: &App) -> AnyElement {
    let details = &frame.details;
    let (shell, in_place_offered) = (frame.shell.clone(), frame.in_place_offered);
    let location = frame
        .workspaces_root
        .as_deref()
        .and_then(worktree_location_hint);
    let p = &theme.palette;
    let existing_mode = details.existing_branch;
    let in_place = !details.new_worktree;
    let submenu_open = details.branch_menu && details.branch_submenu && !in_place;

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

    let branch_item = branch_submenu_trigger(frame, submenu_open, theme, cx);

    let key_shell = shell.clone();
    let branch_row_focus = details.branch_row_focus.clone();
    div()
        .debug_selector(|| "home-start-branch-popover".to_owned())
        .track_focus(&details.menu_focus)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(SPACE_2))
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if !submenu_open {
                return;
            }
            if matches!(event.keystroke.key.as_str(), "escape" | "left") {
                cx.stop_propagation();
                window.focus(&branch_row_focus, cx);
                let _ = key_shell.update(cx, |shell, cx| shell.close_branch_submenu(cx));
            }
        })
        .child(
            div()
                .debug_selector(|| "home-start-branch-menu-title".to_owned())
                .px(px(SPACE_1))
                .text_style(TYPE_LABEL)
                .text_color(p.text.secondary)
                .child(ADDITIONAL_SETTINGS_TITLE),
        )
        .child(
            div()
                .debug_selector(|| "home-start-new-worktree".to_owned())
                .px(px(SPACE_1))
                .child(switch),
        )
        .when(in_place, |column| {
            column.child(
                div()
                    .px(px(SPACE_1))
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
                        .px(px(SPACE_1))
                        .child(existing_switch),
                )
                .child(branch_item)
                .when_some(location, |column, hint| {
                    column.child(
                        div()
                            .px(px(SPACE_1))
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.secondary)
                            .child(hint),
                    )
                })
        })
        .into_any_element()
}

/// The "Branch" row inside the first-level settings menu, anchored to the searchable branch submenu
/// beside it. Hovering, clicking, or pressing Right or Enter opens the submenu.
fn branch_submenu_trigger(
    frame: &HomeFrame,
    submenu_open: bool,
    theme: &Theme,
    cx: &App,
) -> AnyElement {
    let details = &frame.details;
    let p = &theme.palette;
    let value = branch_row_value(&details.values(), frame.project_base.as_deref());
    let branch_focus = details.branch_row_focus.clone();
    let click_shell = frame.shell.clone();
    let key_shell = frame.shell.clone();
    let hover_shell = frame.shell.clone();
    let hover_details = details.clone();
    let fills = Surface::Overlay.fills(theme);

    let mut row = div()
        .id("home-start-branch-item")
        .debug_selector(|| "home-start-branch-item".to_owned())
        .role(Role::MenuItem)
        .aria_label(format!("Branch {value}"))
        .aria_expanded(submenu_open)
        .track_focus(&branch_focus)
        .focus_ring(theme)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_2))
        .w_full()
        .h(px(SIZE_CONTROL_DEFAULT))
        .px(px(SPACE_2))
        .rounded(px(RADIUS_MD))
        .cursor_pointer()
        .child(
            Icon::new(IconName::GitBranch)
                .size(IconSize::Small)
                .color(p.text.secondary),
        )
        .child(
            div()
                .flex_none()
                .text_style(TYPE_BODY)
                .text_color(p.text.primary)
                .child("Branch"),
        )
        .child(
            div()
                .debug_selector(|| "home-start-branch-item-value".to_owned())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_right()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.secondary)
                .child(value),
        )
        .child(
            Icon::new(IconName::ChevronRight)
                .size(IconSize::XSmall)
                .color(p.text.secondary),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let _ = click_shell.update(cx, |shell, cx| shell.open_branch_submenu(cx));
        })
        .on_hover(move |hovered: &bool, _, cx| {
            if *hovered {
                let token = hover_details.next_hover_token();
                let check = hover_details.hover_token.clone();
                let shell = hover_shell.clone();
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(SUBMENU_HOVER_DELAY_MS))
                        .await;
                    if check.get() != token {
                        return;
                    }
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.home_details.branch_menu && !shell.home_details.branch_submenu {
                            shell.open_branch_submenu(cx);
                        }
                    });
                })
                .detach();
            } else {
                hover_details.cancel_hover();
            }
        })
        .on_key_down(
            move |event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                "right" | "enter" | "space" => {
                    cx.stop_propagation();
                    let _ = key_shell.update(cx, |shell, cx| shell.open_branch_submenu(cx));
                }
                "left" if submenu_open => {
                    cx.stop_propagation();
                    let _ = key_shell.update(cx, |shell, cx| shell.close_branch_submenu(cx));
                }
                _ => {}
            },
        );
    row = if submenu_open {
        row.bg(fills.selected)
    } else {
        row.state_fills(theme, Surface::Overlay)
    };

    let (pinned, body) = branch_submenu_content(frame, theme, cx);
    let search_focus = details.search.read(cx).focus_handle(cx);
    let dismiss = frame.shell.clone();
    Popover::new("home-start-branch-submenu", row)
        .open(submenu_open)
        .variant(PopoverVariant::Picker)
        .width(PopoverWidth::Medium)
        .placement(PopoverPlacement::Right)
        .layer(OverlayLayer::Dialog)
        .trigger_focus(branch_focus)
        .initial_focus(search_focus)
        .pinned(pinned)
        .child(body)
        .on_dismiss(move |_, cx| {
            let _ = dismiss.update(cx, |shell, cx| shell.close_branch_submenu(cx));
        })
        .into_any_element()
}

/// The searchable branch submenu: its search field and "Branches" heading stay pinned while only
/// the branch list scrolls.
fn branch_submenu_content(frame: &HomeFrame, theme: &Theme, cx: &App) -> (AnyElement, AnyElement) {
    let (details, branches) = (&frame.details, frame.branches.as_slice());
    let project_base = frame.project_base.as_deref();
    let shell = frame.shell.clone();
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
    let filtered: Vec<&BranchOption> = branches
        .iter()
        .filter(|branch| query.is_empty() || branch.name.to_lowercase().contains(&query))
        .collect();
    let rows = filtered.iter().enumerate().map(|(index, option)| {
        let shell = shell.clone();
        let branch_focus = details.branch_row_focus.clone();
        let value = option.name.clone();
        let chosen = picked.as_deref() == Some(option.name.as_str());
        let row = format!("home-start-branch-row-{index}");
        let icon_color = if option.in_use {
            p.text.disabled
        } else {
            p.text.secondary
        };
        let name_color = if option.in_use {
            p.text.disabled
        } else {
            p.text.primary
        };
        let label = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_style(TYPE_BODY)
                    .text_color(name_color)
                    .child(option.name.clone()),
            )
            .when_some(option.secondary.clone(), |col, secondary| {
                col.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_style(TYPE_CAPTION)
                        .text_color(p.text.tertiary)
                        .child(secondary),
                )
            });
        let base_row = div()
            .id(row.clone())
            .debug_selector(move || row.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(SPACE_2))
            .w_full()
            .min_h(px(SIZE_CONTROL_DEFAULT))
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_MD))
            .child(
                Icon::new(IconName::GitBranch)
                    .size(IconSize::Small)
                    .color(icon_color),
            )
            .child(label);
        if option.in_use {
            base_row
        } else {
            base_row
                .cursor_pointer()
                .state_fills(theme, Surface::Overlay)
                .when(chosen, |row| {
                    row.child(
                        Icon::new(IconName::Check)
                            .size(IconSize::Small)
                            .color(p.accent.fg),
                    )
                })
                .on_click(move |_, window, cx| {
                    window.focus(&branch_focus, cx);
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

    let empty_list = filtered.is_empty();
    let empty_message = if query.is_empty() {
        "No local branches found."
    } else {
        "No matching branches."
    };

    let pinned_cell = details.submenu_bounds.pinned.clone();
    let left_search = details.search.clone();
    let left_shell = shell.clone();
    let left_focus = details.branch_row_focus.clone();
    let action_search = details.search.clone();
    let action_shell = shell.clone();
    let action_focus = details.branch_row_focus.clone();
    let pinned = div()
        .w_full()
        .on_children_prepainted(move |children, _, _| {
            pinned_cell.set(children.first().copied());
        })
        .child(
            div()
                .debug_selector(|| "home-start-branch-submenu".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .capture_action(move |_: &text_field::MoveLeft, window, cx| {
                    if action_search.read(cx).text().is_empty() {
                        cx.stop_propagation();
                        window.focus(&action_focus, cx);
                        let _ = action_shell.update(cx, |shell, cx| shell.close_branch_submenu(cx));
                    }
                })
                .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                    let mods = event.keystroke.modifiers;
                    if event.keystroke.key == "left"
                        && !mods.control
                        && !mods.alt
                        && !mods.platform
                        && !mods.shift
                        && left_search.read(cx).text().is_empty()
                    {
                        cx.stop_propagation();
                        window.focus(&left_focus, cx);
                        let _ = left_shell.update(cx, |shell, cx| shell.close_branch_submenu(cx));
                    }
                })
                .child(details.search.clone())
                .child(
                    div()
                        .debug_selector(|| "home-start-branch-submenu-label".to_owned())
                        .px(px(SPACE_2))
                        .text_style(TYPE_OVERLINE)
                        .text_color(p.text.tertiary)
                        .child(BRANCHES_SECTION_LABEL),
                ),
        )
        .into_any_element();

    let body_cell = details.submenu_bounds.body.clone();
    let body_left_shell = shell.clone();
    let body_left_focus = details.branch_row_focus.clone();
    let body = div()
        .w_full()
        .on_children_prepainted(move |children, _, _| {
            body_cell.set(children.first().copied());
        })
        .child(
            div()
                .debug_selector(|| "home-start-branch-list".to_owned())
                .w_full()
                .flex()
                .flex_col()
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "left" {
                        cx.stop_propagation();
                        window.focus(&body_left_focus, cx);
                        let _ =
                            body_left_shell.update(cx, |shell, cx| shell.close_branch_submenu(cx));
                    }
                })
                .when(empty_list, |list| {
                    list.child(
                        div()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .text_style(TYPE_CAPTION)
                            .text_color(p.text.tertiary)
                            .child(empty_message),
                    )
                })
                .children(rows),
        )
        .into_any_element();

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
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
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

    /// Opens or closes the branch pill's first-level settings menu. It starts closed.
    pub(super) fn toggle_branch_menu(&mut self, cx: &mut Context<Self>) {
        self.home_details.branch_menu = !self.home_details.branch_menu;
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
        // Each opening of the menu starts from an unfiltered list.
        self.home_details.search_dirty = true;
        if self.home_details.branch_menu {
            // The branches are read once per opening of the menu, not each time the submenu shows.
            self.list_home_branches(cx);
        }
        cx.notify();
    }

    /// Closes the branch pill's menu on outside click or Escape, ignoring clicks that landed inside
    /// the open Branch submenu beside it.
    pub(super) fn dismiss_branch_menu(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if self.home_details.branch_submenu && self.home_details.submenu_bounds.contains(pointer) {
            return;
        }
        self.close_branch_menu(cx);
    }

    /// Closes both the branch settings menu and its submenu.
    pub(super) fn close_branch_menu(&mut self, cx: &mut Context<Self>) {
        self.home_details.branch_menu = false;
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
        self.home_details.search_dirty = true;
        cx.notify();
    }

    /// Opens the searchable Branch submenu beside the first-level settings menu. The menu read the branches when it
    /// opened.
    pub(super) fn open_branch_submenu(&mut self, cx: &mut Context<Self>) {
        if !self.home_details.branch_menu || !self.home_details.new_worktree {
            return;
        }
        self.home_details.cancel_hover();
        self.home_details.branch_submenu = true;
        cx.notify();
    }

    /// Closes only the Branch submenu, leaving the first-level settings menu open.
    pub(super) fn close_branch_submenu(&mut self, cx: &mut Context<Self>) {
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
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
                .map(|branch| {
                    let in_use = branch.current || branch.checked_out_elsewhere;
                    let secondary = if in_use {
                        Some("checked out".to_owned())
                    } else {
                        branch.upstream.clone()
                    };
                    BranchOption {
                        name: branch.name.clone(),
                        in_use,
                        secondary,
                    }
                })
                .collect();
        }
        let mut branches: Vec<BranchOption> = project_base
            .map(|name| BranchOption {
                name: name.to_owned(),
                in_use: false,
                secondary: Some("default".to_owned()),
            })
            .into_iter()
            .collect();
        for branch in listed {
            if !branches.iter().any(|item| item.name == branch.name) {
                branches.push(BranchOption {
                    name: branch.name.clone(),
                    in_use: false,
                    secondary: branch.upstream.clone(),
                });
            }
        }
        branches
    }

    /// Picks the branch the new worktree starts from and closes only the submenu; `None` takes the project's base.
    pub(super) fn set_home_base(&mut self, base: Option<String>, cx: &mut Context<Self>) {
        self.home_details.base = base;
        self.home_details.existing_branch = false;
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
        cx.notify();
    }

    /// Picks an existing local branch to check out in a new worktree and closes only the submenu.
    pub(super) fn set_home_existing_branch(
        &mut self,
        branch: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.home_details.existing = branch;
        self.home_details.existing_branch = true;
        self.home_details.branch_submenu = false;
        self.home_details.cancel_hover();
        self.home_details.submenu_bounds.clear();
        cx.notify();
    }

    /// Toggles "Use existing branch" inside the settings menu and refreshes local branches when opening existing mode.
    pub(super) fn set_home_existing_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        self.home_details.existing_branch = on;
        if on {
            self.list_home_branches(cx);
        }
        cx.notify();
    }

    /// Turns the "New worktree" switch on or off, keeping the settings menu open; off, Send registers the project's checkout.
    pub(super) fn set_new_worktree(&mut self, on: bool, cx: &mut Context<Self>) {
        self.home_details.new_worktree = on;
        if !on {
            self.home_details.branch_submenu = false;
            self.home_details.cancel_hover();
            self.home_details.submenu_bounds.clear();
        }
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
        self.home_details
            .sync_search(project.as_deref(), no_project, cx);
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
