//! The Sidebar: Create, Search, the navigation rows, the project tree and its footer (D-SH-01).
//! In Bot Teams it lists the teams instead (D-WS-29).

use std::collections::{BTreeSet, HashMap};

use super::Shell;
use super::session_rename::SessionRename;
use super::session_view::SessionCall;
use super::sidebar_rows::{nav_row, tree_item};
use super::teams;
use super::tooltip::with_tooltip;
use crate::model::morph::ease;
use crate::model::regions::RAIL_WIDTH;
use crate::model::shell::AgentState;
use crate::model::shell_state::ShellModel;
use crate::model::sidebar::{NavRow, SidebarContent, TreeRow, collapse_projects, session_indent};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, Div, Entity, FocusHandle, IntoElement,
    MouseButton, SharedString, Stateful, Window, div, prelude::*, px,
};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::components::search_field::SearchField;
use massorca_ui::components::splitter::{
    Extent, RegionSide, Splitter, SplitterLimits, SplitterModel, room_beside_conversation,
};
use massorca_ui::theme::box_shadows;
use massorca_ui::tokens::{
    DURATION_FAST, EASE_STANDARD, LAYOUT_SIDEBAR_DEFAULT, LAYOUT_SIDEBAR_MAX, LAYOUT_SIDEBAR_MIN,
    RADIUS_LG, SIZE_CONTROL_DEFAULT, SPACE_1, SPACE_2, SPACE_HALF, TYPE_BODY_SM, TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled, Theme};

/// What the Sidebar shows beyond its tree: the collapsed projects, the session title being edited, and the Show archived
/// toggle, drawn while the service offers `agent-archive/1` or `workspace-archive/1` (`archive` is its state then;
/// decisions 0163, 0187).
pub(super) struct SidebarView<'a> {
    pub(super) collapsed: &'a BTreeSet<String>,
    pub(super) renaming: Option<&'a SessionRename>,
    pub(super) session_calls: &'a HashMap<String, SessionCall>,
    pub(super) archive: Option<bool>,
}

fn sidebar_limits(model: &ShellModel) -> SplitterLimits {
    let other_regions: f32 = model
        .inline_regions()
        .into_iter()
        .map(|region| model.region_width(region))
        .sum();
    SplitterLimits {
        default: LAYOUT_SIDEBAR_DEFAULT,
        min: LAYOUT_SIDEBAR_MIN,
        max: LAYOUT_SIDEBAR_MAX,
        room: room_beside_conversation(model.window_width() - RAIL_WIDTH, other_regions),
    }
}

/// The rendered width of the inline left Sidebar, or `None` when the Sidebar is hidden,
/// collapsed to an overlay, or suppressed by a full page.
pub(super) fn inline_sidebar_width(model: &ShellModel) -> Option<f32> {
    if !model.sidebar_inline() {
        return None;
    }
    let limits = sidebar_limits(model);
    Some(model.sidebar_width().clamp(limits.min, limits.ceiling()))
}

/// The Sidebar column. Inline it sits beside the Canvas; as the overlay it floats over the
/// Canvas when the window is too narrow for it (X1). `switch` is the mode switch in progress,
/// if any: its content fades in over it.
pub(super) fn sidebar(
    model: &ShellModel,
    view: SidebarView<'_>,
    search: &Entity<SearchField>,
    overlay: bool,
    switch: Option<u64>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Div {
    let theme = *cx.theme();
    let shell = cx.entity().downgrade();
    let limits = sidebar_limits(model);
    let width = if overlay {
        LAYOUT_SIDEBAR_DEFAULT
    } else {
        model.sidebar_width().clamp(limits.min, limits.ceiling())
    };
    let column = div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(SPACE_HALF))
        .w(px(width))
        .h_full()
        .pt(px(SPACE_1))
        .px(px(SPACE_2))
        .pb(px(SPACE_2));
    let content = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .gap(px(SPACE_HALF));
    let content = match model.sidebar() {
        SidebarContent::Workspaces { nav, tree } => {
            let content = content.child(create_button(&shell)).child(search.clone());
            let content = nav_rows(content, &nav, "nav", &shell, window, cx);
            let archive = view.archive.map(|shown| archive_toggle(&shell, shown));
            content
                .child(projects_header(&theme, &shell, archive))
                .child(tree_list(
                    &collapse_projects(tree, view.collapsed),
                    model,
                    &shell,
                    window,
                    cx,
                    &theme,
                    view.renaming,
                    view.session_calls,
                ))
                .child(footer())
        }
        SidebarContent::BotTeams => {
            let content = content.child(search.clone());
            teams::teams_list(content, &model.bot_teams_sidebar(), &shell, window, cx)
        }
    };
    if overlay {
        if model.sidebar_inline() || !model.sidebar_overlay() {
            return div();
        }
        return column
            .debug_selector(|| "region-overlay-Sidebar".to_owned())
            .absolute()
            .top_0()
            .left_0()
            .bottom_0()
            .bg(theme.palette.surface.overlay)
            .border_1()
            .border_color(theme.palette.border.default)
            .rounded_r(px(RADIUS_LG))
            .shadow(box_shadows(theme.shadows.e2))
            // A click on the overlay itself must not close it (the Canvas click does).
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(fade_in(content, switch, cx));
    }

    let sidebar_column = column
        .bg(theme.palette.surface.frame)
        .debug_selector(|| "sidebar-panel".to_owned())
        .child(fade_in(content, switch, cx));
    let splitter_model = SplitterModel::new(RegionSide::Left, limits, Extent::Open(width));
    let splitter_shell = shell.clone();
    div()
        .flex()
        .flex_row()
        .flex_none()
        .h_full()
        .bg(theme.palette.surface.frame)
        .child(sidebar_column)
        .child(
            Splitter::new("sidebar-splitter", "Sidebar", splitter_model)
                .hidden_at_rest(true)
                .hover_color(theme.palette.border.default.into())
                .on_change(move |extent, _, cx| {
                    let _ = splitter_shell.update(cx, |shell, cx| {
                        match extent {
                            Extent::Open(next_width) => shell.model.set_sidebar_width(next_width),
                            Extent::Collapsed => {
                                if shell.model.sidebar_inline() {
                                    shell.model.toggle_sidebar();
                                }
                            }
                        }
                        cx.notify();
                    });
                }),
        )
}

/// The content of a Sidebar fades in over `duration.fast` when a mode switch starts (screens 3).
/// Reduced motion swaps it at once. The outgoing content is replaced, not faded out.
fn fade_in(content: Div, switch: Option<u64>, cx: &App) -> AnyElement {
    match switch {
        Some(generation) if !cx.reduce_motion() => content
            .with_animation(
                SharedString::from(format!("sidebar-fade-{generation}")),
                Animation::new(DURATION_FAST).with_easing(|t| ease(EASE_STANDARD, t)),
                |content, delta| content.opacity(delta),
            )
            .into_any_element(),
        _ => content.into_any_element(),
    }
}

fn nav_rows(
    column: Div,
    rows: &[NavRow],
    key: &str,
    shell: &gpui::WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let mut column = column;
    for (index, row) in rows.iter().enumerate() {
        let focus = row_focus(window, cx, format!("{key}-{index}"));
        column = column.child(nav_row(row, &focus, shell));
    }
    column
}

/// The focus handle of the row with this key, kept across frames the way IconButton keeps its
/// own, so Tab and the arrow keys reach every row.
pub(super) fn row_focus(window: &mut Window, cx: &mut App, key: String) -> FocusHandle {
    window
        .use_keyed_state(SharedString::from(key), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone()
}

fn create_button(shell: &gpui::WeakEntity<Shell>) -> impl IntoElement {
    let shell = shell.clone();
    Button::new("sidebar-create", "Create")
        .variant(ButtonVariant::Primary)
        .size(ButtonSize::Default)
        .leading_icon(IconName::Plus)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_create_start(window, cx));
        })
}

pub(super) fn projects_header(
    theme: &Theme,
    shell: &gpui::WeakEntity<Shell>,
    archive: Option<AnyElement>,
) -> impl IntoElement {
    let new_project_shell = shell.clone();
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
                .child(header_button(
                    "sidebar-notifications",
                    IconName::Bell,
                    "Notifications",
                ))
                .child(header_button(
                    "sidebar-filter",
                    IconName::ListFilter,
                    "Filter and sort",
                ))
                .child(header_button(
                    "sidebar-add-folder",
                    IconName::FolderPlus,
                    "Add folder",
                ))
                .child(with_tooltip(
                    IconButton::new("sidebar-new-project", IconName::Plus, "New project")
                        .size(ButtonSize::Compact)
                        .on_click(move |window, cx| {
                            let _ = new_project_shell
                                .update(cx, |shell, cx| shell.open_add_project(window, cx));
                        }),
                    "New project",
                ))
                .when_some(archive, |buttons, toggle| buttons.child(toggle)),
        )
}

/// The Show archived toggle: pressed while archived sessions are listed (decision 0163).
fn archive_toggle(shell: &gpui::WeakEntity<Shell>, shown: bool) -> AnyElement {
    let shell = shell.clone();
    let icon = if shown {
        IconName::Eye
    } else {
        IconName::EyeOff
    };
    div()
        .debug_selector(|| "sidebar-show-archived".to_owned())
        .child(with_tooltip(
            IconButton::new("sidebar-show-archived", icon, "Show archived")
                .size(ButtonSize::Compact)
                .toggle(shown)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        let show = !shell.model.show_archived();
                        shell.model.set_show_archived(show);
                        cx.notify();
                    });
                }),
            "Show archived",
        ))
        .into_any_element()
}

fn header_button(id: &'static str, icon: IconName, label: &'static str) -> impl IntoElement {
    with_tooltip(
        IconButton::new(id, icon, label).size(ButtonSize::Compact),
        label,
    )
}

/// A session row whose title is being edited: the field takes the row's place, and Escape closes it (A97).
fn rename_row(rename: &SessionRename, depth: usize, shell: &gpui::WeakEntity<Shell>) -> AnyElement {
    let (shell, selector) = (shell.clone(), format!("sidebar-rename-{}", rename.session));
    div()
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .pl(px(session_indent(depth)))
        .pr(px(SPACE_2))
        .on_key_down(move |event, _, cx| {
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| shell.finish_session_rename(false, cx));
            } else if key == "enter" || key == "numpad-enter" {
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| shell.finish_session_rename(true, cx));
            }
        })
        .child(rename.field.clone())
        .into_any_element()
}

/// The project tree, scrollable on its own. Empty, it says so (A10). A session being renamed shows its field.
#[expect(
    clippy::too_many_arguments,
    reason = "renders the tree with shell context, rename state, and optimistic sending state"
)]
fn tree_list(
    tree: &[TreeRow],
    model: &ShellModel,
    shell: &gpui::WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut App,
    theme: &Theme,
    renaming: Option<&SessionRename>,
    session_calls: &HashMap<String, SessionCall>,
) -> Stateful<Div> {
    let mut list = div()
        .id("sidebar-tree")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(SPACE_HALF))
        .overflow_y_scroll();
    if tree.is_empty() {
        list = list.child(
            div()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.tertiary)
                .child("No projects yet"),
        );
    }
    for (index, row) in tree.iter().enumerate() {
        if let (Some(rename), TreeRow::Session { id, depth, .. }) = (renaming, row)
            && rename.session == *id
        {
            list = list.child(rename_row(rename, *depth, shell));
            continue;
        }
        let team_character = match row {
            TreeRow::Session { id, .. } => model.session_team_character(id),
            _ => None,
        };
        let focus = row_focus(window, cx, format!("tree-{index}"));
        if let Some(next_state) = effective_session_state(row, session_calls) {
            let mut optimistic = row.clone();
            if let TreeRow::Session { state, .. } = &mut optimistic {
                *state = next_state;
            }
            list = list.child(tree_item(&optimistic, index, &focus, shell, team_character));
        } else {
            list = list.child(tree_item(row, index, &focus, shell, team_character));
        }
    }
    list
}

/// Returns `Some(AgentState::Running)` when a session row has an in-flight `SessionCall::Sending`.
pub(super) fn effective_session_state(
    row: &TreeRow,
    session_calls: &HashMap<String, SessionCall>,
) -> Option<AgentState> {
    match row {
        TreeRow::Session { id, .. }
            if matches!(session_calls.get(id), Some(SessionCall::Sending)) =>
        {
            Some(AgentState::Running)
        }
        _ => None,
    }
}

/// The footer row: Help, Locate and the panel toggle. They are placeholders until their
/// features exist.
fn footer() -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(SPACE_HALF))
        .h(px(SIZE_CONTROL_DEFAULT))
        .child(footer_button("sidebar-help", IconName::CircleHelp, "Help"))
        .child(footer_button("sidebar-locate", IconName::Locate, "Locate"))
        .child(footer_button(
            "sidebar-toggle-panel",
            IconName::PanelLeft,
            "Toggle panel",
        ))
}

fn footer_button(id: &'static str, icon: IconName, label: &'static str) -> impl IntoElement {
    with_tooltip(
        IconButton::new(id, icon, label).size(ButtonSize::Default),
        label,
    )
}

impl Shell {
    /// Collapses a project's rows, or expands them again (A10). The next start keeps the fold (SET-02).
    pub(super) fn toggle_project(&mut self, id: &str) {
        if !self.collapsed_projects.remove(id) {
            self.collapsed_projects.insert(id.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::SampleDataSource;
    use crate::model::teams::SampleTeamsSource;
    use crate::shell::bind_keys;
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, point, size};
    use massorca_ui::Appearance;

    #[gpui::test]
    fn inline_sidebar_resizes_on_drag_clamps_to_limits_and_resets_on_double_click(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let initial_bounds = cx
            .debug_bounds("sidebar-panel")
            .expect("inline sidebar panel is drawn");
        assert_eq!(f32::from(initial_bounds.size.width), LAYOUT_SIDEBAR_DEFAULT);

        let hit = cx
            .debug_bounds("splitter-hit")
            .expect("inline sidebar draws the splitter")
            .center();
        let at = |dx: f32| hit + point(px(dx), px(0.));

        cx.simulate_mouse_down(hit, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(20.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(64.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(64.0), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let grown_width = shell.read_with(cx, |shell, _| shell.model().sidebar_width());
        assert_eq!(grown_width, 320.0);
        assert_eq!(
            f32::from(cx.debug_bounds("sidebar-panel").unwrap().size.width),
            320.0
        );

        let hit = cx.debug_bounds("splitter-hit").unwrap().center();
        let at = |dx: f32| hit + point(px(dx), px(0.));
        cx.simulate_mouse_down(hit, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(20.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(200.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(200.0), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(
            shell.read_with(cx, |shell, _| shell.model().sidebar_width()),
            LAYOUT_SIDEBAR_MAX
        );

        let hit = cx.debug_bounds("splitter-hit").unwrap().center();
        cx.simulate_event(MouseDownEvent {
            position: hit,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            position: hit,
            modifiers: Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(
            shell.read_with(cx, |shell, _| shell.model().sidebar_width()),
            LAYOUT_SIDEBAR_DEFAULT
        );
        assert_eq!(
            f32::from(cx.debug_bounds("sidebar-panel").unwrap().size.width),
            LAYOUT_SIDEBAR_DEFAULT
        );
    }

    #[gpui::test]
    fn overlay_sidebar_on_narrow_window_has_no_splitter(cx: &mut TestAppContext) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        cx.simulate_resize(size(px(900.), px(600.)));
        shell.update(cx, |shell, cx| {
            shell.model.toggle_sidebar();
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(shell.read_with(cx, |shell, _| shell.model().sidebar_overlay()));
        assert!(
            cx.debug_bounds("splitter-hit").is_none(),
            "overlay sidebar must never render a splitter"
        );
    }

    #[gpui::test]
    fn sidebar_shows_waiting_status_for_incomplete_checklist_and_running_while_sending(
        cx: &mut TestAppContext,
    ) {
        use super::super::session_view_tests::{chat_s1, draw, kind, session_rig};
        use crate::service::StoreUpdate;
        use massorca_protocol::methods::agents::{Activity, ActivityState, Outcome};
        use massorca_protocol::methods::chat::{
            ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot, MessageState,
        };

        let mut session = chat_s1(false);
        session.activity = Some(Activity {
            state: ActivityState::Done,
            outcome: Some(Outcome::Success),
            ..crate::service::fixtures::base_activity()
        });
        let (rig, cx) = session_rig(cx, vec![kind(true)], vec![session]);

        rig.updates
            .send(StoreUpdate::Chat {
                session: "s1".to_owned(),
                event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                    cursor: ChatCursor {
                        ..crate::service::fixtures::base_chat_cursor()
                    },
                    items: vec![ChatItem {
                        id: "a1".to_owned(),
                        position: 1,
                        seq: 1,
                        body: ChatItemBody::AssistantMessage {
                            text: "```massorca-checklist\n- [x] Built\n- [ ] Staging sign-off\n```"
                                .to_owned(),
                            state: MessageState::Completed,
                        },
                        ..crate::service::fixtures::base_chat_item()
                    }],
                    ..crate::service::fixtures::base_chat_snapshot()
                })),
            })
            .expect("send chat");
        cx.run_until_parked();
        draw(cx);

        rig.shell.read_with(cx, |shell, _| {
            let SidebarContent::Workspaces { tree, .. } = shell.model().sidebar() else {
                panic!("expected workspaces sidebar");
            };
            let row = tree
                .iter()
                .find(|r| matches!(r, TreeRow::Session { id, .. } if id == "s1"))
                .expect("s1 row present");
            assert!(matches!(
                row,
                TreeRow::Session {
                    state: AgentState::Waiting,
                    ..
                }
            ));
            assert_eq!(effective_session_state(row, &shell.session_calls), None);
        });

        rig.shell.update(cx, |shell, cx| {
            shell
                .session_calls
                .insert("s1".to_owned(), SessionCall::Sending);
            cx.notify();
        });
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            let SidebarContent::Workspaces { tree, .. } = shell.model().sidebar() else {
                panic!("expected workspaces sidebar");
            };
            let row = tree
                .iter()
                .find(|r| matches!(r, TreeRow::Session { id, .. } if id == "s1"))
                .expect("s1 row present");
            assert_eq!(
                effective_session_state(row, &shell.session_calls),
                Some(AgentState::Running)
            );
        });
    }
}
