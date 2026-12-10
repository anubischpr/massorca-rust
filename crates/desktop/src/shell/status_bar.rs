//! The Status bar under the Canvas column: agent status, memory, terminals, ports and hosts
//! (D-SH-05). Values come from the status view model; the glyphs are the shell's own.

use super::Shell;
use super::change;
use super::key_table::all_entries;
use super::tooltip::tooltip;
use super::zones::region_focus_ring;
use crate::model::navigation::Mode;
use crate::model::shell::{AgentRunBreakdown, ServiceStatus, ServiceTone, StatusBarModel};
use crate::model::shortcut_list::groups;
use crate::model::status_items::{StatusItem, StatusItemVisibility};
use gpui::{
    AnyElement, Div, Entity, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, Role,
    SharedString, Stateful, WeakEntity, div, point, prelude::*, px,
};
use massorca_ui::components::agent_status::{
    AgentState as GlyphState, AgentStatus, AgentStatusSize,
};
use massorca_ui::components::search_field::SearchField;
use massorca_ui::components::shortcut_list::ShortcutList;
use massorca_ui::style::Surface;
use massorca_ui::tokens::{
    Color, DURATION_TOOLTIP_DELAY, RADIUS_FULL, RADIUS_SM, SIZE_INDICATOR_DOT, SIZE_STATUSBAR,
    SPACE_1, SPACE_3, TYPE_CAPTION,
};
use massorca_ui::{Icon, IconName, IconSize, TextStyled, Theme};

/// What the Keyboard shortcuts popover needs from the shell: whether it is open, its search field,
/// and the query the field holds (A108).
pub(super) struct ShortcutListState<'a> {
    pub(super) open: bool,
    pub(super) search: &'a Entity<SearchField>,
    pub(super) query: &'a str,
}

/// Parameters for rendering the Status bar, grouping status model and active breakdown cleanly.
pub(super) struct StatusBarData<'a> {
    pub(super) status: &'a StatusBarModel,
    pub(super) breakdown: AgentRunBreakdown,
    pub(super) service: Option<&'a ServiceStatus>,
    pub(super) visible: &'a StatusItemVisibility,
    pub(super) mode: Mode,
}

/// The Status bar: 24 px on the Canvas surface with caption text. Agent status sits at the left;
/// memory, terminals, ports and hosts at the right (StatusBar spec). Items share one hover and
/// press treatment and show their full value in a tooltip (StatusItem spec). Right click, or the
/// menu key, opens the visibility menu; the items it hides are left out (StatusBar spec). Bot
/// Teams pages count terminals and ports and name only unreachable hosts (bt-board).
pub(super) fn status_bar(
    data: StatusBarData<'_>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
    shortcuts: &ShortcutListState<'_>,
) -> Stateful<Div> {
    let StatusBarData {
        status,
        breakdown,
        service,
        visible,
        mode,
    } = data;
    let bot_teams = mode == Mode::BotTeams;
    let secondary = theme.palette.text.secondary;
    let open_by_mouse = shell.clone();
    let open_by_key = shell.clone();
    let mut bar = div()
        .id("status-bar")
        .role(Role::Status)
        .aria_label("Status bar")
        .on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                let _ = open_by_mouse.update(cx, |shell, cx| {
                    shell.open_status_menu(event.position, window, cx);
                });
            },
        )
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let key = event.keystroke.key.as_str();
            if key == "menu" || (key == "f10" && event.keystroke.modifiers.shift) {
                // The keyboard has no pointer to anchor the menu to: it opens at the bar's left.
                let at = point(
                    px(SPACE_3),
                    window.viewport_size().height - px(SIZE_STATUSBAR),
                );
                let _ = open_by_key.update(cx, |shell, cx| {
                    shell.open_status_menu(at, window, cx);
                });
                cx.stop_propagation();
            }
        })
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(SPACE_3))
        .w_full()
        .h(px(SIZE_STATUSBAR))
        .px(px(SPACE_3))
        .bg(theme.palette.surface.canvas)
        .focus_visible(|style| style.shadow(region_focus_ring(theme)))
        .text_style(TYPE_CAPTION);
    if visible.is_shown(StatusItem::Agents) {
        bar = bar.child(item(
            "status-agents",
            Some(agents_glyph(breakdown)),
            status.agents_text_with(breakdown),
            status.agents_tooltip_with(breakdown),
            secondary,
            theme,
        ));
    }
    bar = bar.child(div().flex_1());
    let memory = status
        .memory_text()
        .filter(|_| visible.is_shown(StatusItem::Memory));
    if let Some(text) = memory {
        bar = bar.child(item(
            "status-memory",
            None,
            text.clone(),
            text,
            secondary,
            theme,
        ));
    }
    if visible.is_shown(StatusItem::Terminals) {
        let text = if bot_teams {
            status.bot_teams_terminals_text()
        } else {
            status.terminals_text()
        };
        bar = bar.child(item(
            "status-terminals",
            Some(glyph(IconName::SquareTerminal, theme)),
            text.clone(),
            text,
            secondary,
            theme,
        ));
    }
    let ports = if bot_teams {
        status.bot_teams_ports_text()
    } else {
        status.ports_text()
    };
    if let Some(text) = ports.filter(|_| visible.is_shown(StatusItem::Ports)) {
        bar = bar.child(item(
            "status-ports",
            Some(glyph(IconName::Plug, theme)),
            text.clone(),
            text,
            secondary,
            theme,
        ));
    }
    if visible.is_shown(StatusItem::Hosts) {
        bar = bar.child(hosts_item(status, service, bot_teams, theme));
    }
    bar = bar.child(shortcut_item(shortcuts, shell, theme));
    bar
}

/// The Keyboard shortcuts item, last on the right: a keyboard glyph and no text. Its click opens the
/// list above it, with the trailing edges aligned, and a second click closes it (A108).
fn shortcut_item(
    list: &ShortcutListState<'_>,
    shell: &WeakEntity<Shell>,
    theme: &Theme,
) -> AnyElement {
    let secondary = theme.palette.text.secondary;
    let primary = theme.palette.text.primary;
    let fills = Surface::Canvas.fills(theme);
    let toggle = shell.clone();
    let dismiss = shell.clone();
    let open_settings = shell.clone();
    let trigger = div()
        .id("status-shortcuts")
        .debug_selector(|| "status-shortcuts".to_owned())
        .role(Role::Button)
        .aria_label("Keyboard shortcuts")
        .flex()
        .flex_none()
        .items_center()
        .h(px(SIZE_STATUSBAR))
        .px(px(SPACE_1))
        .rounded(px(RADIUS_SM))
        .text_color(secondary)
        .hover(move |style| style.bg(fills.hover).text_color(primary))
        .active(move |style| style.bg(fills.pressed))
        .cursor_pointer()
        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        .tooltip(tooltip("Keyboard shortcuts"))
        .on_click(move |_, _, cx| {
            change(&toggle, cx, |shell| shell.model.toggle_shortcut_list());
        })
        .child(
            Icon::new(IconName::Keyboard)
                .size(IconSize::XSmall)
                .color(secondary),
        );
    let shown = groups(&all_entries(), cfg!(target_os = "macos"), list.query);
    ShortcutList::new("status-shortcut-list", trigger, list.search.clone())
        .open(list.open)
        .query(list.query.to_owned())
        .groups(shown)
        .on_dismiss(move |_, cx| {
            change(&dismiss, cx, |shell| {
                shell.model.close_shortcut_list();
            });
        })
        .on_open_settings(move |_, cx| {
            let _ = open_settings.update(cx, |shell, cx| shell.open_general_settings(cx));
        })
        .into_any_element()
}

/// One status item: an optional glyph and a caption. Its hover fill sits on the Canvas.
fn item(
    key: &'static str,
    glyph: Option<AnyElement>,
    text: impl Into<SharedString>,
    tip: impl Into<SharedString>,
    color: Color,
    theme: &Theme,
) -> impl IntoElement {
    let fills = Surface::Canvas.fills(theme);
    let primary = theme.palette.text.primary;
    let mut row = div()
        .id(key)
        .debug_selector(move || key.to_owned())
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(SIZE_STATUSBAR))
        .px(px(SPACE_1))
        .rounded(px(RADIUS_SM))
        .text_color(color)
        .hover(move |style| style.bg(fills.hover).text_color(primary))
        .active(move |style| style.bg(fills.pressed))
        .tooltip_show_delay(DURATION_TOOLTIP_DELAY)
        .tooltip(tooltip(tip));
    if let Some(glyph) = glyph {
        row = row.child(glyph);
    }
    let text: SharedString = text.into();
    row.child(div().min_w_0().truncate().child(text))
}

/// The hosts item. While the service link is not up it names that state instead of a host count
/// (D-SH-05, "Service not running"). Its dot is solid when every host is reached and a ring when
/// one is not.
fn hosts_item(
    status: &StatusBarModel,
    service: Option<&ServiceStatus>,
    bot_teams: bool,
    theme: &Theme,
) -> AnyElement {
    let link = service.filter(|link| link.tone != ServiceTone::Ok);
    let unreachable = link.is_some() || status.hosts_unreachable > 0;
    let dot = div()
        .flex_none()
        .size(px(SIZE_INDICATOR_DOT))
        .rounded(px(RADIUS_FULL));
    let dot = if unreachable {
        dot.border_1().border_color(theme.palette.border.strong)
    } else {
        dot.bg(theme.palette.status.success_solid)
    };
    let color = if unreachable {
        theme.palette.text.tertiary
    } else {
        theme.palette.text.secondary
    };
    let (text, tip) = match link {
        Some(link) => (link.text.clone(), link.tooltip.clone()),
        None if bot_teams => (status.bot_teams_hosts_text(), status.hosts_tooltip()),
        None => (status.hosts_text(), status.hosts_tooltip()),
    };
    item(
        "status-hosts",
        Some(dot.into_any_element()),
        text,
        tip,
        color,
        theme,
    )
    .into_any_element()
}

fn glyph(name: IconName, theme: &Theme) -> AnyElement {
    Icon::new(name)
        .size(IconSize::XSmall)
        .color(theme.palette.text.secondary)
        .into_any_element()
}

/// The agents glyph shows the most urgent state: waiting for the user, then running, then idle.
fn agents_glyph(breakdown: AgentRunBreakdown) -> AnyElement {
    let state = if breakdown.workspaces_waiting > 0 || breakdown.bot_teams_waiting > 0 {
        GlyphState::Waiting
    } else if breakdown.workspaces_running > 0 || breakdown.bot_teams_running > 0 {
        GlyphState::Running
    } else {
        GlyphState::Idle
    };
    AgentStatus::new(state)
        .size(AgentStatusSize::XSmall)
        .into_any_element()
}
