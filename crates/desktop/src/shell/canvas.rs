//! The Canvas: the Conversation, the regions beside it and the overlay region (D-SH-01, A5).

use std::cell::Cell;
use std::rc::Rc;

use super::Shell;
use super::automations::{self, AutomationsFrame};
use super::calendar::{self, CalendarFrame};
use super::home_start::{self, HomeFrame};
use super::marketplace::{self, MarketplaceFrame};
use super::pairing::{self, PairingFrame};
use super::remote_session_view as remote_session;
use super::session_view::{self, SessionFrame};
use super::settings::{self, SettingsFrame};
use super::setup;
use super::start_page::{self, StartFrame};
use super::teams;
use super::work_panel::{self, WorkFrame};
use super::zones::{ZoneFocus, region_focus_ring};
use crate::model::canvas::Canvas;
use crate::model::navigation::{Mode, Page};
use crate::model::region_cycle::Zone;
use crate::model::regions::{Placement, Region};
use crate::model::shell::{ServiceNotice, ServiceTone};
use crate::model::shell_state::ShellModel;
use crate::model::teams::{BoardOwner, TeamPage};
use crate::model::work_panel::ToastPlacement;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, IntoElement, MouseButton, WeakEntity, Window, div,
    prelude::*, px,
};
use massorca_ui::components::error_state::{ErrorState, ErrorStateVariant};
use massorca_ui::components::rose_logo::rose_logo;
use massorca_ui::components::splitter::{Extent, RegionSide, Splitter, SplitterModel};
use massorca_ui::components::toast::Toasts;
use massorca_ui::theme::box_shadows;
use massorca_ui::tokens::{
    LAYOUT_CONVERSATION_MIN, LAYOUT_CONVERSATION_READING, RADIUS_CANVAS, RADIUS_LG, SIZE_TOOLBAR,
    SPACE_1, SPACE_3, SPACE_4, TYPE_BODY_SM, TYPE_HEADING, TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, TextStyled, Theme};

/// The Canvas: the Conversation and the inline regions, with an open overlay on top (D-SH-01).
/// What the full pages and the start page draw from, gathered by the shell for one frame.
pub(super) struct PageFrames<'a> {
    pub settings: SettingsFrame<'a>,
    pub start: Option<StartFrame>,
    /// The start page with no workspace, while a service can start sessions.
    pub home: Option<HomeFrame>,
    pub setup_rows: Vec<crate::model::setup::SetupRow>,
    /// The Work panel, while its region is on screen.
    pub work_panel: Option<WorkFrame>,
    /// The body of the Project sidebar, when it is on screen.
    pub project: Option<AnyElement>,
    /// The body of the Session summary region, when it is on screen.
    pub session_summary: Option<AnyElement>,
    /// The diff of the file open from Source control, which takes the Canvas over the start page.
    pub diff: Option<AnyElement>,
    /// The Marketplace page's frame, while a Marketplace view or item page is on screen.
    pub marketplace: Option<MarketplaceFrame>,
    /// The Automations page's frame, while the Canvas shows that page (decision 0123).
    pub automations: Option<AutomationsFrame>,
    /// The Calendar page's frame, while the Canvas shows that page (decision 0124).
    pub calendar: Option<CalendarFrame>,
    /// The Teamwork Campaigns page, while the Canvas shows `Page::Teamwork`.
    pub teamwork: Option<AnyElement>,
    /// The Pairing page's state and fields (D-PR-01).
    pub pairing: PairingFrame,
    /// The open session's view, while the Canvas shows a session.
    pub session: Option<SessionFrame>,
    /// The open session of a paired host, while the Canvas shows one that This PC does not run (STAT-16).
    pub remote_session: Option<remote_session::RemoteSessionFrame>,
    /// The Conference room, while the Canvas shows one.
    pub room: Option<teams::RoomFrame>,
    /// The New or Edit routine form, while the Canvas shows that page.
    pub routine_form: Option<&'a teams::RoutineForm>,
    /// Where the Canvas toast stack anchors to stay clear of any active browser tab.
    pub toast_placement: ToastPlacement,
}

pub(super) fn canvas(
    model: &ShellModel,
    zones: &ZoneFocus,
    mut pages: PageFrames<'_>,
    conversation_size: Rc<Cell<Option<(f32, f32)>>>,
    window: &mut Window,
    cx: &mut Context<Shell>,
) -> Div {
    let theme = *cx.theme();
    let inline_regions = model.inline_regions();
    let overlay = model
        .overlay()
        .filter(|region| *region != Region::Sidebar && !inline_regions.contains(region));
    let shell = cx.entity().downgrade();
    let mut work = pages.work_panel.take();
    let mut project = pages.project.take();
    let mut session_summary = pages.session_summary.take();
    let toast_placement = pages.toast_placement;
    let surface = div()
        .debug_selector(|| "canvas".to_owned())
        .track_focus(zones.get(Zone::Conversation))
        .focus_visible(|style| style.shadow(region_focus_ring(&theme)))
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .bg(theme.palette.surface.canvas)
        .rounded_tl(px(RADIUS_CANVAS))
        .overflow_hidden()
        .child(conversation(
            model,
            &shell,
            pages,
            conversation_size,
            window,
            cx,
            &theme,
        ))
        .children(inline_regions.into_iter().map(|region| {
            let body = region_body(region, &mut work, &mut project, &mut session_summary, cx);
            inline_region_column(
                region,
                model,
                &shell,
                zones.get(Zone::of_region(region)).clone(),
                &theme,
                body,
            )
        }));
    let toast_host = match toast_placement {
        ToastPlacement::BottomRight => div()
            .debug_selector(|| "toast-host-right".to_owned())
            .absolute()
            .inset_0()
            .child(Toasts::stack(cx)),
        ToastPlacement::BottomLeft { lane_width, .. } => div()
            .debug_selector(|| "toast-host-left".to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(lane_width))
            .child(Toasts::stack(cx)),
    };
    surface
        .children(overlay.and_then(|region| {
            let body = region_body(region, &mut work, &mut project, &mut session_summary, cx)?;
            Some(overlay_panel(
                region,
                zones.get(Zone::of_region(region)).clone(),
                &theme,
                body,
            ))
        }))
        .child(toast_host)
}

/// The body of a region, taken once: the Work panel's pane, the Project sidebar's body, or the
/// Session summary column.
fn region_body(
    region: Region,
    work: &mut Option<WorkFrame>,
    project: &mut Option<AnyElement>,
    session_summary: &mut Option<AnyElement>,
    cx: &mut App,
) -> Option<AnyElement> {
    match region {
        Region::WorkPanel => work.take().map(|frame| work_panel::work_panel(frame, cx)),
        Region::ProjectSidebar => project.take(),
        Region::SessionSummary => session_summary.take(),
        Region::Sidebar => None,
    }
}

fn conversation(
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    pages: PageFrames<'_>,
    conversation_size: Rc<Cell<Option<(f32, f32)>>>,
    window: &mut Window,
    cx: &mut App,
    theme: &Theme,
) -> AnyElement {
    // The Settings page fills the Canvas, so it is not centred in a box.
    if model.canvas() == Canvas::Page(Page::Settings) {
        return settings::settings_page(pages.settings, window, cx);
    }
    if model.canvas() == Canvas::Page(Page::Setup) {
        return setup::setup_page(&pages.setup_rows, shell, cx);
    }
    if model.canvas() == Canvas::Page(Page::Pairing) {
        return pairing::pairing_page(&pages.pairing, cx);
    }
    // The Marketplace fills the Canvas too, with its own navigation column (D-EX-01).
    if let (Canvas::Page(Page::Marketplace(_)), Some(frame)) = (model.canvas(), pages.marketplace) {
        return marketplace::page(frame, window, cx);
    }
    // A service that cannot be reached takes the Canvas: its page, not a banner over an empty one.
    if let Some(notice) = model
        .snapshot()
        .service_notice
        .as_ref()
        .filter(|notice| notice.tone == ServiceTone::Unreachable)
    {
        return service_down_page(notice, shell);
    }
    if let (Canvas::Page(Page::Teamwork), Some(page)) = (model.canvas(), pages.teamwork) {
        return page;
    }
    // A diff opened from Source control or Files takes the Canvas over the workspace, session or home view.
    if matches!(
        model.canvas(),
        Canvas::Workspace(_) | Canvas::Session(_) | Canvas::Home(Mode::Workspaces)
    ) && let Some(diff) = pages.diff
    {
        return diff;
    }
    // The start page is laid out from the top, so it is not centred in a box either.
    if let Canvas::Workspace(_) = model.canvas() {
        return match pages.start {
            Some(frame) => start_page::start_page(frame, window, cx),
            None => placeholder(
                "Workspace",
                "This workspace is not listed by the service.",
                theme,
            )
            .into_any_element(),
        };
    }
    let body: AnyElement = match model.canvas() {
        Canvas::Home(Mode::Workspaces) => match pages.home {
            Some(frame) => home_start::home_page(frame, window, cx),
            None => start_page(theme).into_any_element(),
        },
        Canvas::Home(Mode::BotTeams) => teams::bot_teams_home(model, shell, cx),
        Canvas::Team(TeamPage::Board(team)) => {
            teams::board_page(model, shell, BoardOwner::Team(team), window, cx)
        }
        Canvas::Team(TeamPage::Project(team, project)) => {
            teams::project_page(model, shell, team, project, window, cx)
        }
        Canvas::Team(TeamPage::Routines(team)) => {
            teams::routines_page(model, shell, team, window, cx)
        }
        Canvas::Team(TeamPage::Memory(team)) => teams::memory_page(model, shell, team, window, cx),
        Canvas::Team(TeamPage::Files(team)) => match model.teams().team(team) {
            Some(team) => teams::files_page(team, shell, window, cx),
            None => placeholder("Files", "This team is gone.", theme).into_any_element(),
        },
        Canvas::Team(TeamPage::Conference(_)) => match pages.room {
            Some(frame) => teams::conference_page(frame, window, cx),
            None => placeholder("Conference room", "This team is gone.", theme).into_any_element(),
        },
        Canvas::Session(_) => match (pages.session, pages.remote_session) {
            (Some(frame), _) => session_view::session_page(frame, cx),
            (None, Some(frame)) => remote_session::remote_session_page(frame, cx),
            (None, None) if model.open_remote_session().is_some() => {
                placeholder("Session", "This session is not listed by its host.", theme)
                    .into_any_element()
            }
            (None, None) => placeholder(
                "Session",
                "This session is not listed by the service.",
                theme,
            )
            .into_any_element(),
        },
        Canvas::Team(TeamPage::NewRoutine(_) | TeamPage::EditRoutine(_, _)) => {
            match pages.routine_form {
                Some(form) => teams::routine_form_page(form, model, shell, cx),
                None => {
                    placeholder("Routine", "This page is not built yet.", theme).into_any_element()
                }
            }
        }
        Canvas::Team(TeamPage::RoutineHistory(team, routine)) => {
            teams::routine_history_page(model, shell, team, routine, cx)
        }
        // Drawn above: the start page is not centred in the box below.
        Canvas::Workspace(_) => placeholder(
            "Workspace",
            "This workspace is not listed by the service.",
            theme,
        )
        .into_any_element(),
        Canvas::Page(Page::Automations) => match pages.automations {
            Some(frame) => automations::page(&frame, cx),
            None => {
                placeholder("Automations", "This page is not built yet.", theme).into_any_element()
            }
        },
        Canvas::Page(Page::Calendar) => match pages.calendar {
            Some(frame) => calendar::page(&frame, cx),
            None => {
                placeholder("Calendar", "This page is not built yet.", theme).into_any_element()
            }
        },
        Canvas::Page(page) => {
            placeholder(page.title(), "This page is not built yet.", theme).into_any_element()
        }
    };
    div()
        .relative()
        .flex_1()
        .min_w(px(LAYOUT_CONVERSATION_MIN))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        // Records the Conversation's size as it paints; the probe takes no room.
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), _, _| {
                    conversation_size.set(Some((
                        f32::from(bounds.size.width),
                        f32::from(bounds.size.height),
                    )));
                },
            )
            .absolute()
            .size_full(),
        )
        .child(body)
        .into_any_element()
}

/// The start page on sample data, which has no service to start with: the rose logo and the
/// question (A40).
fn start_page(theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(SPACE_3))
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .child(rose_logo())
        .child(
            div()
                .text_style(TYPE_HEADING)
                .text_color(theme.palette.text.primary)
                .child("What should we work on?"),
        )
}

/// A centred title and a note for a Canvas content that is not built yet.
fn placeholder(title: &str, note: &str, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(SPACE_1))
        .child(
            div()
                .text_style(TYPE_HEADING)
                .text_color(theme.palette.text.primary)
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(theme.palette.text.tertiary)
                .child(note.to_owned()),
        )
}

/// The page for a service that cannot be reached: what it is, Retry, and the start error behind
/// Show details (cross-cutting "Service not running").
fn service_down_page(notice: &ServiceNotice, shell: &WeakEntity<Shell>) -> AnyElement {
    let retry = shell.clone();
    let mut page = ErrorState::new("service-down", "MassOrca service is not running")
        .variant(ErrorStateVariant::Page)
        .explanation(
            "Projects, agents and terminals run in the local service on this PC. Retry starts it. Show details has the last start error.",
        )
        .on_retry(move |_, cx| {
            let _ = retry.update(cx, |shell, _| shell.retry_service_now());
        });
    if let Some(detail) = &notice.detail {
        page = page.details(detail.clone());
    }
    div()
        .debug_selector(|| "service-down".to_owned())
        .w_full()
        .max_w(px(LAYOUT_CONVERSATION_READING))
        .p(px(SPACE_4))
        .child(page)
        .into_any_element()
}

/// A region docked beside the Conversation, at its preferred width, with a draggable splitter
/// on the left edge of the Work panel (D-SH-01).
fn inline_region_column(
    region: Region,
    model: &ShellModel,
    shell: &WeakEntity<Shell>,
    focus: FocusHandle,
    theme: &Theme,
    body: Option<AnyElement>,
) -> AnyElement {
    if region != Region::WorkPanel {
        return region_column_with_width(region, model.region_width(region), focus, theme, body)
            .into_any_element();
    }
    let limits = model.work_panel_limits();
    let width = model.work_panel_width().clamp(limits.min, limits.ceiling());
    let splitter_model = SplitterModel::new(RegionSide::Right, limits, Extent::Open(width));
    let splitter_shell = shell.clone();
    let column = region_column_with_width(region, width, focus, theme, body);
    div()
        .flex()
        .flex_row()
        .flex_none()
        .h_full()
        .child(
            div()
                .h_full()
                .flex_none()
                .debug_selector(|| "work-panel-splitter".to_owned())
                .child(
                    Splitter::new("work-panel-splitter", "Work panel", splitter_model)
                        .hidden_at_rest(true)
                        .hover_color(theme.palette.border.default.into())
                        .on_change(move |extent, _, cx| {
                            let _ = splitter_shell.update(cx, |shell, cx| {
                                match extent {
                                    Extent::Open(next_width) => {
                                        shell.model.set_work_panel_width(next_width);
                                        crate::ui_state::remember_work_panel_width(
                                            cx,
                                            shell.model.work_panel_width(),
                                        );
                                    }
                                    Extent::Collapsed => {
                                        if shell.model.region_visible(Region::WorkPanel)
                                            && shell.model.placement(Region::WorkPanel)
                                                == Placement::Inline
                                        {
                                            shell.model.toggle_region(Region::WorkPanel);
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        }),
                ),
        )
        .child(column)
        .into_any_element()
}

#[cfg(test)]
fn region_column_div(
    region: Region,
    focus: FocusHandle,
    theme: &Theme,
    body: Option<AnyElement>,
) -> Div {
    region_column_with_width(region, region.default_width(), focus, theme, body)
}

fn region_column_with_width(
    region: Region,
    width: f32,
    focus: FocusHandle,
    theme: &Theme,
    body: Option<AnyElement>,
) -> Div {
    let selector = format!("region-column-{}", region.name());
    div()
        .debug_selector(move || selector.clone())
        .track_focus(&focus)
        .focus_visible(|style| style.shadow(region_focus_ring(theme)))
        .flex_none()
        .w(px(width))
        .min_w(px(region.min_width()))
        .h_full()
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        // Session summary integrates visually with the chat without a vertical divider.
        .when(region != Region::SessionSummary, |el| {
            el.border_l_1().border_color(theme.palette.border.subtle)
        })
        .when(region != Region::SessionSummary, |el| {
            el.child(region_header(region, theme))
        })
        .children(body)
}

/// A region open over the Canvas when the window is too narrow to fit it inline (X1).
fn overlay_panel(
    region: Region,
    focus: FocusHandle,
    theme: &Theme,
    body: AnyElement,
) -> impl IntoElement {
    let selector = format!("region-overlay-{}", region.name());
    div()
        .debug_selector(move || selector.clone())
        .track_focus(&focus)
        .focus_visible(|style| {
            style.shadow([region_focus_ring(theme), box_shadows(theme.shadows.e2)].concat())
        })
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(region.default_width()))
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .bg(theme.palette.surface.overlay)
        .border_1()
        .border_color(theme.palette.border.default)
        .rounded_l(px(RADIUS_LG))
        .shadow(box_shadows(theme.shadows.e2))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(region != Region::SessionSummary, |el| {
            el.child(region_header(region, theme))
        })
        .child(body)
}

fn region_header(region: Region, theme: &Theme) -> impl IntoElement {
    let selector = format!("region-header-{}", region.name());
    div()
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .h(px(SIZE_TOOLBAR))
        .px(px(SPACE_3))
        .text_style(TYPE_TITLE_SM)
        .text_color(theme.palette.text.primary)
        .truncate()
        .child(region.name())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::SampleDataSource;
    use crate::model::teams::SampleTeamsSource;
    use crate::shell::bind_keys;
    use gpui::{TestAppContext, size};
    use massorca_ui::Appearance;

    #[gpui::test]
    fn session_summary_omits_left_divider_while_other_inline_regions_keep_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (focus_summary, focus_work, focus_project, theme) = cx.update(|cx| {
            (
                cx.focus_handle(),
                cx.focus_handle(),
                cx.focus_handle(),
                *cx.theme(),
            )
        });
        let mut summary_col =
            region_column_div(Region::SessionSummary, focus_summary, &theme, None);
        assert!(
            summary_col.style().border_widths.left.is_none(),
            "Session summary must omit the left border width"
        );
        assert!(
            summary_col.style().border_color.is_none(),
            "Session summary must omit the left border color"
        );

        let mut work_col = region_column_div(Region::WorkPanel, focus_work, &theme, None);
        assert_eq!(
            work_col.style().border_widths.left,
            Some(px(1.).into()),
            "Work panel keeps its 1px left divider"
        );

        let mut project_col =
            region_column_div(Region::ProjectSidebar, focus_project, &theme, None);
        assert_eq!(
            project_col.style().border_widths.left,
            Some(px(1.).into()),
            "Project sidebar keeps its 1px left divider"
        );

        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        // Wide enough for both WorkPanel and SessionSummary to dock inline (SessionSummary gives way below 1408px).
        cx.simulate_resize(size(px(1600.), px(900.)));
        shell.update(cx, |shell, cx| {
            shell.model.show_region(Region::SessionSummary);
            shell.model.show_region(Region::WorkPanel);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(
            cx.debug_bounds("region-header-Session summary").is_none(),
            "Session summary omits the region header row so only cards render"
        );
        let summary_bounds = cx
            .debug_bounds("region-column-Session summary")
            .expect("Session summary inline column is drawn");
        let summary_body_bounds = cx
            .debug_bounds("session-summary-body")
            .expect("Session summary body is drawn");
        assert_eq!(
            summary_body_bounds.origin.x, summary_bounds.origin.x,
            "Session summary has no 1px left border inset"
        );

        let work_bounds = cx
            .debug_bounds("region-column-Work panel")
            .expect("Work panel inline column is drawn");
        let work_header_bounds = cx
            .debug_bounds("region-header-Work panel")
            .expect("Work panel header is drawn");
        assert_eq!(
            work_header_bounds.origin.x,
            work_bounds.origin.x + px(1.),
            "Work panel preserves its 1px left border inset"
        );
    }

    #[gpui::test]
    fn widening_clears_session_summary_overlay_without_ghost_panel_across_work_panel_close_and_session_switch(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });

        cx.simulate_resize(size(px(1200.), px(900.)));
        shell.update(cx, |shell, cx| {
            shell.model.show_region(Region::WorkPanel);
            shell.model.show_region(Region::SessionSummary);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(cx.debug_bounds("region-column-Work panel").is_some());
        assert!(cx.debug_bounds("region-overlay-Session summary").is_some());
        assert!(cx.debug_bounds("region-column-Session summary").is_none());

        cx.simulate_resize(size(px(1600.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(shell.read_with(cx, |shell, _| shell.model().overlay().is_none()));
        assert!(cx.debug_bounds("region-overlay-Session summary").is_none());
        assert!(cx.debug_bounds("region-column-Session summary").is_some());
        assert!(cx.debug_bounds("region-column-Work panel").is_some());

        shell.update(cx, |shell, cx| {
            shell.model.toggle_region(Region::WorkPanel);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(cx.debug_bounds("region-column-Work panel").is_none());
        assert!(cx.debug_bounds("region-overlay-Work panel").is_none());
        assert!(cx.debug_bounds("region-overlay-Session summary").is_none());
        assert!(cx.debug_bounds("region-column-Session summary").is_some());

        shell.update(cx, |shell, cx| {
            shell.model.open_session("s1a");
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(cx.debug_bounds("region-overlay-Session summary").is_none());
        assert!(cx.debug_bounds("region-column-Session summary").is_some());
        assert!(cx.debug_bounds("session-summary-body").is_some());
    }

    #[gpui::test]
    fn widening_clears_sidebar_overlay_and_renders_inline_only(cx: &mut TestAppContext) {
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
        assert!(cx.debug_bounds("region-overlay-Sidebar").is_some());
        assert!(cx.debug_bounds("sidebar-panel").is_none());

        cx.simulate_resize(size(px(1200.), px(600.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(shell.read_with(cx, |shell, _| {
            !shell.model().sidebar_overlay()
                && shell.model().sidebar_inline()
                && !shell.model().has_overlay()
        }));
        assert!(cx.debug_bounds("region-overlay-Sidebar").is_none());
        assert!(cx.debug_bounds("sidebar-panel").is_some());
    }

    #[gpui::test]
    fn inline_work_panel_resizes_on_drag_clamps_resets_and_persists_width(cx: &mut TestAppContext) {
        use gpui::{Modifiers, MouseDownEvent, MouseUpEvent, point};
        use massorca_profile::Profile;
        use massorca_ui::tokens::{LAYOUT_WORKPANEL_DEFAULT, LAYOUT_WORKPANEL_MIN};

        let temp = tempfile::tempdir().expect("temp home");
        let profile = Profile::resolve_with(Some(temp.path().to_path_buf()), None, |_| None)
            .expect("profile resolves");

        cx.update(|cx| {
            Theme::set(Appearance::Dark, cx);
            bind_keys(cx);
            crate::ui_state::install(cx, profile.clone(), crate::ui_state::UiState::default());
        });
        let (shell, cx) = cx.add_window_view(|window, cx| {
            Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        shell.update(cx, |shell, cx| {
            shell.model.show_region(Region::WorkPanel);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let initial_bounds = cx
            .debug_bounds("region-column-Work panel")
            .expect("inline work panel is drawn");
        assert_eq!(
            f32::from(initial_bounds.size.width),
            LAYOUT_WORKPANEL_DEFAULT
        );

        let hit = cx
            .debug_bounds("work-panel-splitter")
            .expect("work panel splitter is drawn")
            .center();
        let at = |dx: f32| hit + point(px(dx), px(0.));

        // Dragging left widens the right-side Work panel by 80px.
        cx.simulate_mouse_down(hit, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(-20.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(-80.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(-80.0), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let widened = shell.read_with(cx, |shell, _| shell.model().work_panel_width());
        assert_eq!(widened, 560.0);
        assert_eq!(
            f32::from(
                cx.debug_bounds("region-column-Work panel")
                    .unwrap()
                    .size
                    .width
            ),
            560.0
        );
        cx.update(|_, cx| {
            assert_eq!(crate::ui_state::saved_work_panel_width(cx), Some(560.0));
        });

        // Dragging far right clamps to LAYOUT_WORKPANEL_MIN before the snap distance.
        let hit = cx.debug_bounds("work-panel-splitter").unwrap().center();
        let at = |dx: f32| hit + point(px(dx), px(0.));
        cx.simulate_mouse_down(hit, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(20.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at(240.0), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at(240.0), MouseButton::Left, Modifiers::none());
        cx.update(|window, cx| window.draw(cx).clear(cx));

        assert_eq!(
            shell.read_with(cx, |shell, _| shell.model().work_panel_width()),
            LAYOUT_WORKPANEL_MIN
        );

        // Double-clicking resets to LAYOUT_WORKPANEL_DEFAULT and persists it.
        let hit = cx.debug_bounds("work-panel-splitter").unwrap().center();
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
            shell.read_with(cx, |shell, _| shell.model().work_panel_width()),
            LAYOUT_WORKPANEL_DEFAULT
        );
        cx.update(|_, cx| {
            assert_eq!(
                crate::ui_state::saved_work_panel_width(cx),
                Some(LAYOUT_WORKPANEL_DEFAULT)
            );
        });
    }
}
