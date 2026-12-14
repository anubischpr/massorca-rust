//! The Title bar: Sidebar toggle, navigation, title, region toggles and window controls (D-SH-03).

use super::tooltip::{tooltip, with_tooltip};
use super::zones::region_focus_ring;
use super::{Shell, change};
use crate::model::canvas::Canvas;
use crate::model::regions::Region;
use crate::model::shell_state::ShellModel;
use crate::model::title_bar::{
    BackControl, RegionToggle, SessionTerminal, TitleBarModel, title_bar as title_bar_model,
};
use gpui::{
    AnyElement, App, Decorations, Div, IntoElement, MouseButton, MouseDownEvent, WeakEntity,
    Window, WindowControlArea, div, prelude::*, px, svg,
};
use massorca_ui::components::button::{Button, ButtonSize, ButtonVariant};
use massorca_ui::components::icon_button::IconButton;
use massorca_ui::tokens::{
    SIZE_ICON_SM, SIZE_TITLEBAR_CONTROL_WIDTH, SIZE_TITLEBAR_MACOS, SIZE_TITLEBAR_WINDOWS, SPACE_1,
    SPACE_2, SPACE_HALF, TYPE_TITLE_SM,
};
use massorca_ui::{IconName, TextStyled, Theme};

/// Whether the Title bar draws its own minimise, maximise and close. On Linux the platform frame
/// has its own controls whenever the platform draws the frame, so the Title bar leaves them out.
pub(super) fn draws_window_controls(decorations: Decorations, linux: bool) -> bool {
    !(linux && matches!(decorations, Decorations::Server))
}

/// The Title bar row, above the Sidebar and the Canvas column (D-SH-03).
pub(super) fn title_bar(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    maximized: bool,
    show_controls: bool,
    theme: &Theme,
) -> Div {
    let bar = title_bar_model(model);
    let left_sidebar_width = bar
        .full_page
        .is_none()
        .then(|| super::sidebar::inline_sidebar_width(model))
        .flatten();
    let mut row = div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1))
        .h(px(bar_height()))
        .w_full()
        .pl(px(SPACE_1 + SPACE_HALF))
        .bg(theme.palette.surface.frame)
        .focus_visible(|style| style.shadow(region_focus_ring(theme)));
    if let Some(width) = left_sidebar_width {
        row = row.child(
            div()
                .debug_selector(|| "title-sidebar-spacer".to_owned())
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .gap(px(SPACE_1))
                .w(px(width))
                .children(
                    bar.show_sidebar_toggle
                        .then(|| sidebar_toggle(&bar, shell.clone())),
                )
                .child(history(&bar, shell)),
        );
    } else {
        row = row
            .children(
                bar.show_sidebar_toggle
                    .then(|| sidebar_toggle(&bar, shell.clone())),
            )
            .child(history(&bar, shell));
    }
    row = row.child(title(&bar, theme)).children(right_group(
        &bar,
        matches!(model.canvas(), Canvas::Session(_)),
        shell,
    ));
    if show_controls && !cfg!(target_os = "macos") {
        row = row.child(window_controls(maximized, shell, theme));
    }
    row
}

fn bar_height() -> f32 {
    if cfg!(target_os = "macos") {
        SIZE_TITLEBAR_MACOS
    } else {
        SIZE_TITLEBAR_WINDOWS
    }
}

fn sidebar_toggle(bar: &TitleBarModel, shell: WeakEntity<Shell>) -> impl IntoElement {
    let button = IconButton::new("sidebar-toggle", IconName::PanelLeft, bar.sidebar_label)
        .size(ButtonSize::Default)
        .on_click(move |_, cx| change(&shell, cx, |shell| shell.model.toggle_sidebar()));
    with_tooltip(button, bar.sidebar_label)
}

/// The Back control the page's artboard shows (D-SH-03): Back and Forward on a session, one Back on
/// a full page, and none on a Bot Teams page, whose team tree in the Sidebar leads back.
fn history(bar: &TitleBarModel, shell: &WeakEntity<Shell>) -> Div {
    let row = div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(SPACE_1));
    match bar.back {
        BackControl::None => row,
        BackControl::Labelled => {
            let back = shell.clone();
            let page_back = Button::new("back-page", "Back")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Default)
                .leading_icon(IconName::ArrowLeft)
                .disabled(!bar.can_go_back)
                .on_click(move |_, cx| change(&back, cx, |shell| shell.model.go_back()));
            row.debug_selector(|| "title-back".to_owned())
                .child(page_back)
        }
        BackControl::Icon => {
            let back = shell.clone();
            let page_back = IconButton::new("back-page-icon", IconName::ArrowLeft, "Back")
                .size(ButtonSize::Default)
                .disabled(!bar.can_go_back)
                .on_click(move |_, cx| change(&back, cx, |shell| shell.model.go_back()));
            row.debug_selector(|| "title-back".to_owned())
                .child(with_tooltip(page_back, "Back"))
        }
        BackControl::History => {
            let back = shell.clone();
            let forward = shell.clone();
            let back_button = IconButton::new("back", IconName::ArrowLeft, "Back")
                .size(ButtonSize::Default)
                .disabled(!bar.can_go_back)
                .on_click(move |_, cx| change(&back, cx, |shell| shell.model.go_back()));
            let forward_button = IconButton::new("forward", IconName::ArrowRight, "Forward")
                .size(ButtonSize::Default)
                .disabled(!bar.can_go_forward)
                .on_click(move |_, cx| change(&forward, cx, |shell| shell.model.go_forward()));
            row.debug_selector(|| "title-back".to_owned())
                .child(with_tooltip(back_button, "Back"))
                .child(with_tooltip(forward_button, "Forward"))
        }
    }
}

/// The session title, or the page title on a full page. The empty part of the bar drags the
/// window, and a double click zooms it.
fn title(bar: &TitleBarModel, theme: &Theme) -> impl IntoElement {
    let color = if bar.title_is_placeholder {
        theme.palette.text.tertiary
    } else {
        theme.palette.text.primary
    };
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .items_center()
        .px(px(SPACE_2))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(
            MouseButton::Left,
            |event: &MouseDownEvent, window: &mut Window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            },
        )
        .child(
            div()
                .id("title-text")
                .debug_selector(|| "title-text".to_owned())
                .min_w_0()
                .truncate()
                .text_style(TYPE_TITLE_SM)
                .text_color(color)
                .child(bar.title.clone())
                .tooltip(tooltip(bar.title.clone())),
        )
}

fn region_toggle(toggle: RegionToggle, shell: WeakEntity<Shell>) -> impl IntoElement {
    let (id, icon) = toggle_icon(toggle.region);
    let region = toggle.region;
    let name = region.name();
    let button = IconButton::new(id, icon, name)
        .size(ButtonSize::Default)
        .toggle(toggle.on)
        .on_click(move |_, cx| {
            change(&shell, cx, move |shell| shell.model.toggle_region(region));
        });
    with_tooltip(button, name)
}

/// The right group in the order the artboards draw it: New chat, Terminal, the region toggles, and Open in Work panel
/// before the Project sidebar toggle (RegionToggle).
fn right_group(
    bar: &TitleBarModel,
    in_session: bool,
    shell: &WeakEntity<Shell>,
) -> Vec<AnyElement> {
    let mut items: Vec<AnyElement> = Vec::new();
    if bar.new_chat {
        items.push(new_chat_button(shell).into_any_element());
    }
    if let Some(workspace) = &bar.new_terminal_in {
        items.push(terminal_button(workspace, shell).into_any_element());
    }
    let mut open_session = bar
        .session_terminal
        .as_ref()
        .map(|session| open_in_work_panel_button(session, shell).into_any_element());
    for toggle in &bar.region_toggles {
        if toggle.region == Region::SessionSummary && !in_session {
            continue;
        }
        if toggle.region == Region::ProjectSidebar {
            items.extend(open_session.take());
        }
        items.push(region_toggle(*toggle, shell.clone()).into_any_element());
    }
    items.extend(open_session);
    items
}

/// New chat: the start page of the current workspace, or of none, with its composer focused.
fn new_chat_button(shell: &WeakEntity<Shell>) -> impl IntoElement {
    let shell = shell.clone();
    let button = IconButton::new("title-new-chat", IconName::MessageSquarePlus, "New chat")
        .size(ButtonSize::Default)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_new_chat(window, cx));
        });
    div()
        .flex_none()
        .debug_selector(|| "title-new-chat".to_owned())
        .child(with_tooltip(button, "New chat"))
}

/// Terminal: a new terminal in the workspace's Work panel, through the create the start page's Open terminal uses.
fn terminal_button(workspace: &str, shell: &WeakEntity<Shell>) -> impl IntoElement {
    let (shell, workspace) = (shell.clone(), workspace.to_owned());
    let button = IconButton::new("title-terminal", IconName::Terminal, "Terminal")
        .size(ButtonSize::Default)
        .on_click(move |window, cx| {
            let _ = shell.update(cx, |shell, cx| {
                shell.open_terminal(workspace.clone(), window, cx)
            });
        });
    div()
        .flex_none()
        .debug_selector(|| "title-terminal".to_owned())
        .child(with_tooltip(button, "Terminal"))
}

/// Open in Work panel: shows the Work panel with the open session's terminal selected.
fn open_in_work_panel_button(
    session: &SessionTerminal,
    shell: &WeakEntity<Shell>,
) -> impl IntoElement {
    let (shell, session) = (shell.clone(), session.clone());
    let button = IconButton::new(
        "title-open-in-work-panel",
        IconName::ExternalLink,
        "Open in Work panel",
    )
    .size(ButtonSize::Default)
    .on_click(move |_, cx| {
        let _ = shell.update(cx, |shell, cx| {
            shell.open_session_terminal(&session.workspace, &session.terminal, cx)
        });
    });
    div()
        .flex_none()
        .debug_selector(|| "title-open-in-work-panel".to_owned())
        .child(with_tooltip(button, "Open in Work panel"))
}

fn toggle_icon(region: Region) -> (&'static str, IconName) {
    match region {
        Region::SessionSummary => ("toggle-session-summary", IconName::ListChecks),
        Region::WorkPanel => ("toggle-work-panel", IconName::PanelBottom),
        Region::ProjectSidebar => ("toggle-project-sidebar", IconName::PanelRight),
        Region::Sidebar => ("toggle-sidebar", IconName::PanelLeft),
    }
}

/// Minimise, maximise and close, drawn by the app with the native hit areas (D-SH-03).
fn window_controls(maximized: bool, shell: &WeakEntity<Shell>, theme: &Theme) -> impl IntoElement {
    let (maximise_label, maximise_icon) = if maximized {
        ("Restore", IconName::Copy)
    } else {
        ("Maximise", IconName::Square)
    };
    div()
        .flex()
        .flex_row()
        .flex_none()
        .h(px(bar_height()))
        .child(window_control(
            "window-minimise",
            "Minimise",
            IconName::Minus,
            WindowControlArea::Min,
            false,
            theme,
            |window, _| window.minimize_window(),
        ))
        .child(window_control(
            "window-maximise",
            maximise_label,
            maximise_icon,
            WindowControlArea::Max,
            false,
            theme,
            |window, _| window.zoom_window(),
        ))
        .child(window_control(
            "window-close",
            "Close",
            IconName::X,
            WindowControlArea::Close,
            true,
            theme,
            {
                let shell = shell.clone();
                move |window, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.request_close(window, cx));
                }
            },
        ))
}

/// One 46 by 36 window control. Close turns danger on hover; the others take the frame hover fill.
fn window_control(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    area: WindowControlArea,
    danger: bool,
    theme: &Theme,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let (hover_fill, pressed_fill, hover_icon) = if danger {
        (
            theme.palette.status.danger_solid,
            theme.palette.status.danger_pressed,
            theme.palette.status.danger_on,
        )
    } else {
        (
            theme.palette.fill.hover_frame,
            theme.palette.fill.pressed_frame,
            theme.palette.text.primary,
        )
    };
    let control = div()
        .id(id)
        .group(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(SIZE_TITLEBAR_CONTROL_WIDTH))
        .h_full()
        .window_control_area(area)
        .hover(move |style| style.bg(hover_fill))
        .active(move |style| style.bg(pressed_fill))
        .on_click(move |_, window, cx| activate(window, cx))
        .child(
            svg()
                .path(icon.path())
                .size(px(SIZE_ICON_SM))
                .flex_none()
                .text_color(theme.palette.text.secondary)
                .group_hover(id, move |style| style.text_color(hover_icon)),
        );
    with_tooltip(control, label)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Tiling;

    fn app_drawn_frame() -> Decorations {
        Decorations::Client {
            tiling: Tiling::default(),
        }
    }

    #[test]
    fn on_linux_a_platform_frame_leaves_the_controls_to_the_frame() {
        assert!(!draws_window_controls(Decorations::Server, true));
    }

    #[test]
    fn on_linux_an_app_drawn_frame_keeps_the_controls() {
        assert!(draws_window_controls(app_drawn_frame(), true));
    }

    #[test]
    fn other_platforms_keep_the_controls_whatever_the_decorations() {
        assert!(draws_window_controls(Decorations::Server, false));
        assert!(draws_window_controls(app_drawn_frame(), false));
    }

    #[test]
    fn inline_sidebar_width_matches_clamped_width_only_when_sidebar_is_inline() {
        use crate::data::{DataSource, SampleDataSource};
        use crate::model::navigation::Page;
        use massorca_ui::tokens::{LAYOUT_SIDEBAR_DEFAULT, LAYOUT_SIDEBAR_MIN};

        let mut model = ShellModel::new(SampleDataSource.snapshot(), 1440.0);
        assert_eq!(
            super::super::sidebar::inline_sidebar_width(&model),
            Some(LAYOUT_SIDEBAR_DEFAULT)
        );

        model.set_sidebar_width(320.0);
        assert_eq!(
            super::super::sidebar::inline_sidebar_width(&model),
            Some(320.0)
        );

        // Opening inline right regions reduces available room beside the conversation.
        model.toggle_region(Region::SessionSummary);
        model.toggle_region(Region::WorkPanel);
        model.toggle_region(Region::ProjectSidebar);
        model.set_window_width(1420.0);
        let clamped = super::super::sidebar::inline_sidebar_width(&model)
            .expect("sidebar stays inline above 928px");
        assert!((LAYOUT_SIDEBAR_MIN..=320.0).contains(&clamped));

        // Full pages suppress the inline sidebar spacer.
        model.open_page(Page::Settings);
        assert_eq!(super::super::sidebar::inline_sidebar_width(&model), None);

        // Narrow windows collapse the sidebar to an overlay, so no inline width.
        model.go_back();
        model.set_window_width(900.0);
        assert_eq!(super::super::sidebar::inline_sidebar_width(&model), None);

        // Hidden sidebar also returns None.
        model.set_window_width(1440.0);
        model.toggle_sidebar();
        assert_eq!(super::super::sidebar::inline_sidebar_width(&model), None);
    }

    #[gpui::test]
    fn title_bar_gates_session_summary_toggle_and_create_collapses_work_panel(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::data::SampleDataSource;
        use crate::model::teams::SampleTeamsSource;
        use gpui::{Modifiers, px, size};
        use massorca_ui::{Appearance, Theme as UiTheme};

        cx.update(|cx| {
            UiTheme::set(Appearance::Dark, cx);
            crate::shell::bind_keys(cx);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        cx.simulate_resize(size(px(1600.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        // On an open session, SessionSummary toggle is drawn.
        assert!(
            cx.debug_bounds("icon-button:toggle-session-summary")
                .is_some()
        );

        // Open WorkPanel while in session, then click "+ Create".
        shell.update(cx, |shell, cx| {
            shell.model.show_region(Region::WorkPanel);
            shell.model.show_region(Region::SessionSummary);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.read_with(cx, |shell, _| {
            assert!(shell.model().region_visible(Region::WorkPanel));
            assert!(shell.model().region_visible(Region::SessionSummary));
        });

        let create_bounds = cx
            .debug_bounds("button:sidebar-create")
            .expect("sidebar Create button drawn");
        cx.simulate_click(create_bounds.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.model().canvas(),
                Canvas::Home(crate::model::navigation::Mode::Workspaces)
            );
            assert!(!shell.model().region_visible(Region::WorkPanel));
            assert!(!shell.model().region_visible(Region::SessionSummary));
        });
        assert!(
            cx.debug_bounds("icon-button:toggle-session-summary")
                .is_none(),
            "SessionSummary toggle hidden outside Canvas::Session"
        );

        // User can still open WorkPanel on demand via its toggle button in + Create.
        let wp_toggle = cx
            .debug_bounds("icon-button:toggle-work-panel")
            .expect("WorkPanel toggle drawn in + Create");
        cx.simulate_click(wp_toggle.center(), Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        shell.read_with(cx, |shell, _| {
            assert!(shell.model().region_visible(Region::WorkPanel));
        });
    }
}
