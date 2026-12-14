//! The Sessions tab of the Project sidebar (D-AG-22, A101): the project's sessions in three groups, each row two lines.
//! A row opens its session and carries the same tooltip as the Sidebar's session row.

use gpui::prelude::*;
use gpui::{AnyElement, App, MouseButton, SharedString, WeakEntity, div, px};
use massorca_ui::components::agent_icon::{AgentIcon, AgentIconSize};
use massorca_ui::components::agent_status::{AgentStatus, AgentStatusSize};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::row_tooltip::RowTooltip;
use massorca_ui::components::scroll_area::ScrollArea;
use massorca_ui::tokens::{
    DURATION_TOOLTIP_DELAY, SIZE_ICON_SM, SPACE_1, SPACE_2, TYPE_BODY, TYPE_BODY_SM, TYPE_CAPTION,
    TYPE_OVERLINE,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

use super::Shell;
use super::rail::agent_kind;
use super::session_tooltip::row_tooltip_lines;
use super::sidebar_rows::glyph_state;
use crate::model::sessions_tab::{TabRow, TabSection, is_dimmed, sessions_tab_sections};
use crate::model::shell::SessionRow;
use crate::model::usage;

/// A row's height: its two lines (D-AG-22).
const ROW_HEIGHT: f32 = 40.0;
/// A child's indent: one step of `size.icon.sm` and `space.2`, so its agent mark lines up with the parent's (A85).
const CHILD_STEP: f32 = SIZE_ICON_SM + SPACE_2;

/// The Sessions tab's body: the project's sessions in their groups, or a note when it has none.
pub(super) fn sessions_tab(shell: &Shell, handle: &WeakEntity<Shell>, cx: &App) -> AnyElement {
    let import_project = {
        let state = shell.store.read(cx).state();
        (state.connection.is_connected() && state.history_offered && state.history_import_offered)
            .then(|| shell.project_sidebar_project(cx))
            .flatten()
    };
    let sections = project_sessions(shell, cx)
        .map(|top| sessions_tab_sections(&top))
        .unwrap_or_default();
    if sections.is_empty() {
        let mut empty =
            EmptyState::new("project-sessions-empty", "Sessions").explanation("No sessions yet.");
        empty = match import_project {
            Some(project_id) => empty.action(import_history_button(project_id, handle)),
            None => empty.action(new_session_button(handle)),
        };
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .p(px(SPACE_2))
            .child(empty)
            .into_any_element();
    }
    let active_session = shell.model.snapshot().active_session.as_deref();
    let is_live_service = shell.service.is_some();
    let body = sections
        .iter()
        .fold(div().flex().flex_col(), |column, section| {
            column.child(section_element(
                section,
                active_session,
                is_live_service,
                handle,
                cx,
            ))
        });
    let scroll = ScrollArea::new("sessions-scroll").child(body);
    let mut actions = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(SPACE_1))
        .px(px(SPACE_2))
        .pt(px(SPACE_2))
        .flex_none()
        .child(new_session_button(handle));
    if let Some(project_id) = import_project {
        actions = actions.child(import_history_button(project_id, handle));
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(actions)
        .child(div().flex_1().min_h_0().child(scroll))
        .into_any_element()
}

fn new_session_button(handle: &WeakEntity<Shell>) -> Button {
    let handle = handle.clone();
    Button::new("sessions-new", "New session")
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .leading_icon(IconName::Plus)
        .on_click(move |window, cx| {
            let _ = handle.update(cx, |shell, cx| {
                shell.open_new_chat(window, cx);
            });
        })
}

fn import_history_button(project_id: String, handle: &WeakEntity<Shell>) -> Button {
    let handle = handle.clone();
    Button::new("sessions-import-history", "Import history…")
        .variant(ButtonVariant::Secondary)
        .size(ButtonSize::Compact)
        .leading_icon(IconName::History)
        .on_click(move |_, cx| {
            let _ = handle.update(cx, |shell, cx| {
                shell.open_history_import_for_project(project_id.clone(), cx);
            });
        })
}

/// The top sessions of the active project across its hosts, each with its children below it. They come
/// from the snapshot the sidebar tree draws, so the tab and the tree show the same sessions.
pub(super) fn project_sessions(shell: &Shell, cx: &App) -> Option<Vec<SessionRow>> {
    let snapshot = shell.model.snapshot();
    if let Some(project_id) = shell.project_sidebar_project(cx)
        && let Some(project) = snapshot
            .projects
            .iter()
            .find(|project| project.id == project_id)
    {
        return Some(
            project
                .hosts
                .iter()
                .flat_map(|host| host.sessions.clone())
                .collect(),
        );
    }
    let workspace = shell.project_sidebar_workspace(cx)?;
    let project = snapshot.projects.iter().find(|project| {
        project
            .hosts
            .iter()
            .any(|host| host.workspaces.iter().any(|found| found.id == workspace))
    })?;
    Some(
        project
            .hosts
            .iter()
            .flat_map(|host| host.sessions.clone())
            .collect(),
    )
}

/// One group: its heading, then its rows.
fn section_element(
    section: &TabSection,
    active_session: Option<&str>,
    is_live_service: bool,
    handle: &WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    let heading = div()
        .px(px(SPACE_2))
        .pt(px(SPACE_2))
        .pb(px(SPACE_1))
        .text_style(TYPE_OVERLINE)
        .text_color(p.text.secondary)
        .child(section.group.header());
    section
        .rows
        .iter()
        .fold(div().flex().flex_col().child(heading), |column, row| {
            let selected = active_session == Some(row.id.as_str());
            column.child(row_element(row, selected, is_live_service, handle, cx))
        })
        .into_any_element()
}

/// One session row: its first line (glyph, agent, title and last activity) and its second line (the preview, aligned
/// with the title). A click opens the session; a right click opens its session menu when backed by a service.
fn row_element(
    row: &TabRow,
    selected: bool,
    is_live_service: bool,
    handle: &WeakEntity<Shell>,
    cx: &App,
) -> AnyElement {
    let p = cx.theme().palette;
    let indent = CHILD_STEP * row.depth as f32;
    let ago = row
        .last_activity_ms
        .map(|at| usage::age_text(usage::now_ms() - at));
    let glyph = glyph_state(row.state);
    let first_line = div()
        .flex()
        .items_center()
        .gap(px(SPACE_2))
        .min_w_0()
        .child(AgentStatus::new(glyph).size(AgentStatusSize::Small))
        .child(AgentIcon::new(agent_kind(row.agent)).size(AgentIconSize::Small))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_style(TYPE_BODY)
                .text_color(if is_dimmed(row.state) {
                    p.text.tertiary
                } else {
                    p.text.primary
                })
                .child(row.title.clone()),
        )
        .children(ago.map(|text| {
            div()
                .flex_none()
                .tabular_figures()
                .text_style(TYPE_CAPTION)
                .text_color(p.text.tertiary)
                .child(text)
        }));
    let second_line = div()
        .min_w_0()
        .truncate()
        .pl(px(SIZE_ICON_SM * 2.0 + SPACE_2 * 2.0))
        .text_style(TYPE_BODY_SM)
        .text_color(p.text.tertiary)
        .child(row.preview.clone().unwrap_or_default());
    let lines = row_tooltip_lines(&row.tooltip);
    let id = row.id.clone();
    let selector = format!("session-tab-row-{}", row.id);
    let open = handle.clone();
    let mut element = div()
        .id(SharedString::from(format!("session-tab-{}", row.id)))
        .debug_selector(move || selector.clone())
        .aria_selected(selected)
        .h(px(ROW_HEIGHT))
        .flex()
        .flex_col()
        .justify_center()
        .pl(px(SPACE_2 + indent))
        .pr(px(SPACE_2))
        .cursor_pointer()
        .when(selected, |element| element.bg(p.fill.selected_canvas))
        .when(!selected, |element| {
            element.when_some(glyph.row_tint(&p), |element, tint| element.bg(tint))
        })
        .hover(move |style| style.bg(p.fill.hover_raised))
        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        .tooltip(move |_, cx| cx.new(|_| RowTooltip(lines.clone())).into())
        .on_click(move |_, _, cx| {
            let session = id.clone();
            let _ = open.update(cx, |shell, cx| {
                shell.close_file(cx);
                shell.open_session(&session, cx);
                cx.notify();
            });
        });
    if is_live_service {
        let menu_shell = handle.clone();
        let menu_session = row.id.clone();
        let menu_workspace = row.workspace_id.clone();
        element = element.on_mouse_down(MouseButton::Right, move |_, window, cx| {
            let session = menu_session.clone();
            let workspace = menu_workspace.clone();
            let _ = menu_shell.update(cx, |shell, cx| {
                shell.open_session_menu(Some(session), workspace, true, window, cx);
            });
        });
    }
    element
        .child(first_line)
        .child(second_line)
        .into_any_element()
}
