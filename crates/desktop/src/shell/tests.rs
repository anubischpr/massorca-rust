//! Element tests of the shell in a test window (no visible window is opened).

use super::workspace_dialogs::MenuTarget;
use super::*;
use crate::data::{DataSource, SampleDataSource};
use crate::model::canvas::Canvas;
use crate::model::navigation::{Mode, Page};
use crate::model::palette::{PaletteGroup, PaletteMode, PaletteModel};
use crate::model::region_cycle::Zone;
use crate::model::regions::Region;
use crate::model::shell::{Agent, ShellSnapshot, UsageModel, UsageStatus};
use crate::model::sidebar::SidebarContent;
use crate::model::status_items::StatusItem;
use crate::model::teams::{SampleTeamsSource, TeamId, TeamPage};
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, TestAppContext,
    VisualTestContext, point, px, size,
};
use massorca_ui::{ActiveTheme, Appearance, Theme};

/// The sample data without an open session: the landing view.
struct Landing;

impl DataSource for Landing {
    fn snapshot(&self) -> ShellSnapshot {
        let mut snapshot = SampleDataSource.snapshot();
        snapshot.session_title = None;
        snapshot
    }
}

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Clicks the centre of the element with this debug selector, after a fresh draw.
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
}

/// Presses and releases one key. GPUI turns the release of a focused Enter or Space into a click,
/// so the release has to be sent too.
pub(super) fn press_key(cx: &mut VisualTestContext, key: &str) {
    let os = cx.update(|_, cx| cx.platform_info().os);
    let keystroke = Keystroke::parse_with_os(key, os).unwrap();
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}

fn navigation(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> (Mode, Page) {
    shell.read_with(cx, |shell, _| {
        (
            shell.model().navigation().mode,
            shell.model().navigation().page,
        )
    })
}

#[gpui::test]
fn the_shell_opens_on_home_with_sample_data(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model().snapshot().projects.len(), 2);
        assert_eq!(shell.model().navigation().page, Page::Home);
    });
}

/// Draws the current state once in each theme, so a broken paint in either shows up here.
fn draw_in_both_themes(cx: &mut VisualTestContext) {
    for appearance in [Appearance::Dark, Appearance::Light] {
        cx.update(|_, cx| Theme::set(appearance, cx));
        draw(cx);
    }
}

#[gpui::test]
fn every_shell_surface_renders_in_both_themes(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw_in_both_themes(cx);
    cx.simulate_keystrokes(palette_key());
    draw_in_both_themes(cx);
    cx.simulate_keystrokes("escape");
    click(cx, "rail-tasks");
    draw_in_both_themes(cx);
    click(cx, "rail-mode");
    click(cx, "rail-mode");
    draw_in_both_themes(cx);
    cx.simulate_resize(size(px(900.), px(600.)));
    shell.update(cx, |shell, cx| {
        shell.model.toggle_sidebar();
        cx.notify();
    });
    draw_in_both_themes(cx);
}

#[gpui::test]
fn the_landing_view_with_a_region_open_renders_in_both_themes(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) =
        cx.add_window_view(|window, cx| Shell::new(&Landing, &SampleTeamsSource, window, cx));
    shell.update(cx, |shell, _| {
        shell.model.toggle_region(Region::WorkPanel);
    });
    for appearance in [Appearance::Dark, Appearance::Light] {
        cx.update(|_, cx| Theme::set(appearance, cx));
        draw(cx);
    }
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().inline_regions()),
        vec![Region::WorkPanel]
    );
}

#[gpui::test]
fn the_mode_button_returns_home_first_and_then_switches_twice(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-tasks");
    assert_eq!(navigation(&shell, cx), (Mode::Workspaces, Page::Tasks));
    click(cx, "rail-mode");
    assert_eq!(navigation(&shell, cx), (Mode::Workspaces, Page::Home));
    click(cx, "rail-mode");
    assert_eq!(navigation(&shell, cx), (Mode::BotTeams, Page::Home));
}

#[gpui::test]
fn the_rail_theme_toggle_switches_the_appearance(cx: &mut TestAppContext) {
    setup(cx);
    let (_shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-theme");
    let appearance = cx.update(|_, cx| cx.theme().appearance);
    assert_eq!(appearance, Appearance::Light);
}

#[gpui::test]
fn a_title_bar_toggle_opens_its_region_inline(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "tip:Work panel");
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().inline_regions()),
        vec![Region::WorkPanel]
    );
}

#[gpui::test]
fn the_sidebar_leaves_full_pages_and_returns_with_the_mode_home(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    assert!(shell.read_with(cx, |shell, _| shell.model().sidebar_inline()));
    click(cx, "rail-tasks");
    assert!(!shell.read_with(cx, |shell, _| shell.model().sidebar_inline()));
    click(cx, "rail-mode");
    assert!(shell.read_with(cx, |shell, _| shell.model().sidebar_inline()));
}

#[gpui::test]
fn a_click_on_the_canvas_closes_the_sidebar_overlay(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    shell.update(cx, |shell, cx| {
        shell.model.toggle_sidebar();
        cx.notify();
    });
    draw(cx);
    assert!(shell.read_with(cx, |shell, _| shell.model().sidebar_overlay()));
    click(cx, "canvas");
    assert!(!shell.read_with(cx, |shell, _| shell.model().sidebar_overlay()));
}

#[gpui::test]
fn the_status_bar_sits_under_the_canvas_and_names_the_hosts(cx: &mut TestAppContext) {
    setup(cx);
    let (_shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    let canvas = cx.debug_bounds("canvas").expect("the canvas is drawn");
    let hosts = cx
        .debug_bounds("status-hosts")
        .expect("the hosts item is drawn");
    assert!(f32::from(hosts.top()) >= f32::from(canvas.bottom()) - 0.5);
    assert!(f32::from(hosts.left()) > f32::from(canvas.left()));
}

fn palette_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    }
}

fn palette_query(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<String> {
    shell.read_with(cx, |shell, _| {
        shell
            .model()
            .palette()
            .map(|palette| palette.query().to_owned())
    })
}

/// A shell with the palette open, drawn.
fn shell_with_palette_open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    (shell, cx)
}

#[gpui::test]
fn the_command_palette_is_600_px_wide(cx: &mut TestAppContext) {
    let (_shell, cx) = shell_with_palette_open(cx);
    let panel = cx
        .debug_bounds("command-palette")
        .expect("the palette is drawn");
    assert_eq!(f32::from(panel.size.width), 600.0);
}

#[gpui::test]
fn the_palette_input_row_is_44_px_tall(cx: &mut TestAppContext) {
    let (_shell, cx) = shell_with_palette_open(cx);
    let row = cx
        .debug_bounds("palette-input-row")
        .expect("the input row is drawn");
    assert_eq!(f32::from(row.size.height), 44.0);
}

#[gpui::test]
fn mod_k_opens_the_palette_and_a_command_typed_into_it_runs_on_enter(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    assert_eq!(palette_query(&shell, cx).as_deref(), Some(""));
    cx.simulate_input("theme");
    draw(cx);
    assert_eq!(palette_query(&shell, cx).as_deref(), Some("theme"));
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(palette_query(&shell, cx), None);
    let appearance = cx.update(|_, cx| cx.theme().appearance);
    assert_eq!(appearance, Appearance::Light);
}

#[gpui::test]
fn escape_closes_the_palette_and_returns_focus_to_the_shell(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert_eq!(palette_query(&shell, cx), None);
    let focused = cx.update(|window, cx| {
        let focus = shell.read(cx).focus.clone();
        focus.is_focused(window)
    });
    assert!(focused);
}

#[gpui::test]
fn the_arrow_keys_move_the_active_palette_row(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    cx.simulate_input("t");
    draw(cx);
    cx.simulate_keystrokes("down");
    let active = shell.read_with(cx, |shell, _| {
        shell
            .model()
            .palette()
            .map(|palette| palette.active_index())
    });
    assert_eq!(active, Some(1));
}

fn zone_has_focus(shell: &Entity<Shell>, cx: &mut VisualTestContext, zone: Zone) -> bool {
    cx.update(|window, cx| shell.read(cx).zones.get(zone).is_focused(window))
}

#[gpui::test]
fn f6_moves_focus_through_the_frame_and_shift_f6_steps_back(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    assert!(zone_has_focus(&shell, cx, Zone::TitleBar));
    cx.simulate_keystrokes("f6");
    draw(cx);
    let rail_item_focused =
        cx.update(|window, cx| shell.read(cx).rail.focus_target().is_focused(window));
    assert!(rail_item_focused);
    cx.simulate_keystrokes("shift-f6");
    draw(cx);
    assert!(zone_has_focus(&shell, cx, Zone::TitleBar));
}

fn rail_item_has_focus(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| shell.read(cx).rail.focus_target().is_focused(window))
}

#[gpui::test]
fn tab_moves_focus_from_the_rail_to_the_next_tab_stop(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    assert!(rail_item_has_focus(&shell, cx));
    press_key(cx, "tab");
    draw(cx);
    assert!(
        !rail_item_has_focus(&shell, cx),
        "Tab moves focus past the rail"
    );
}

#[gpui::test]
fn shift_tab_returns_focus_to_the_rail_tab_stop(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    press_key(cx, "tab");
    draw(cx);
    press_key(cx, "shift-tab");
    draw(cx);
    assert!(
        rail_item_has_focus(&shell, cx),
        "Shift-Tab returns to the rail's tab stop"
    );
}

#[gpui::test]
fn the_rail_tab_stop_follows_the_arrow_keys(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    press_key(cx, "down");
    draw(cx);
    press_key(cx, "tab");
    draw(cx);
    press_key(cx, "shift-tab");
    draw(cx);
    assert!(
        rail_item_has_focus(&shell, cx),
        "the arrow key moved the one rail tab stop, so Shift-Tab lands on the moved item"
    );
}

#[gpui::test]
fn escape_closes_a_region_overlay_opened_on_a_narrow_window(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    // A resize refreshes the real window; the test window needs the view told to re-render.
    shell.update(cx, |_, cx| cx.notify());
    draw(cx);
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().window_width()),
        900.0
    );
    shell.update(cx, |shell, _| {
        shell.model.toggle_region(Region::SessionSummary);
    });
    draw(cx);
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().overlay()),
        Some(Region::SessionSummary)
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().overlay()),
        None
    );
}

/// The text the sidebar Search field holds, as typed.
fn search_query(shell: &Entity<Shell>, cx: &VisualTestContext) -> String {
    shell.read_with(cx, |shell, cx| shell.search.read(cx).text(cx).to_owned())
}

#[gpui::test]
fn escape_clears_the_search_field_when_no_overlay_is_open(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    let search = shell.read_with(cx, |shell, cx| shell.search.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&search, cx));
    draw(cx);
    cx.simulate_input("abc");
    assert_eq!(search_query(&shell, cx), "abc");
    cx.simulate_keystrokes("escape");
    assert_eq!(search_query(&shell, cx), "");
}

#[gpui::test]
fn escape_closes_an_open_overlay_before_the_search_field_sees_it(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    cx.simulate_resize(size(px(900.), px(600.)));
    // A resize refreshes the real window; the test window needs the view told to re-render.
    shell.update(cx, |_, cx| cx.notify());
    draw(cx);
    shell.update(cx, |shell, _| shell.model.toggle_sidebar());
    draw(cx);
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().overlay()),
        Some(Region::Sidebar)
    );
    let search = shell.read_with(cx, |shell, cx| shell.search.read(cx).focus_handle(cx));
    cx.update(|window, cx| window.focus(&search, cx));
    draw(cx);
    cx.simulate_input("abc");
    cx.simulate_keystrokes("escape");
    assert_eq!(
        shell.read_with(cx, |shell, _| shell.model().overlay()),
        None
    );
    assert_eq!(search_query(&shell, cx), "abc");
}

/// Sample data whose rings show the reading states other than a percentage.
struct UsageStates;

impl DataSource for UsageStates {
    fn snapshot(&self) -> ShellSnapshot {
        let mut snapshot = SampleDataSource.snapshot();
        let states = [
            UsageStatus::Loading,
            UsageStatus::NotReported,
            UsageStatus::Unavailable,
            UsageStatus::Failed { last: None },
        ];
        snapshot.usage = states
            .into_iter()
            .enumerate()
            .map(|(index, status)| {
                UsageModel::new(
                    Agent::Claude,
                    u8::try_from(index + 1).unwrap_or(1),
                    status,
                    String::new(),
                )
            })
            .collect();
        snapshot
    }
}

/// Sample data whose one ring reads signed out.
struct SignedOutUsage;

impl DataSource for SignedOutUsage {
    fn snapshot(&self) -> ShellSnapshot {
        let mut snapshot = SampleDataSource.snapshot();
        let ring = UsageModel::new(Agent::Claude, 1, UsageStatus::SignedOut, String::new());
        snapshot.usage = vec![ring];
        snapshot
    }
}

fn usage_popover(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<usize> {
    shell.read_with(cx, |shell, _| shell.model().usage_popover())
}

#[gpui::test]
fn a_usage_ring_opens_its_popover_and_a_second_press_closes_it(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-usage-0");
    assert_eq!(usage_popover(&shell, cx), Some(0));
    draw(cx);
    assert!(
        cx.debug_bounds("popover-panel").is_some(),
        "the popover is drawn"
    );
    click(cx, "rail-usage-0");
    assert_eq!(usage_popover(&shell, cx), None);
}

#[gpui::test]
fn escape_closes_an_open_usage_popover(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-usage-1");
    assert_eq!(usage_popover(&shell, cx), Some(1));
    cx.simulate_keystrokes("escape");
    assert_eq!(usage_popover(&shell, cx), None);
}

#[gpui::test]
fn a_ring_without_a_percentage_still_opens_its_popover(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) =
        cx.add_window_view(|window, cx| Shell::new(&UsageStates, &SampleTeamsSource, window, cx));
    click(cx, "rail-usage-2");
    draw(cx);
    assert_eq!(usage_popover(&shell, cx), Some(2));
    assert!(cx.debug_bounds("popover-panel").is_some());
}

#[gpui::test]
fn the_open_accounts_link_opens_agents_and_accounts_and_closes_the_popover(
    cx: &mut TestAppContext,
) {
    setup(cx);
    let (shell, cx) = cx
        .add_window_view(|window, cx| Shell::new(&SignedOutUsage, &SampleTeamsSource, window, cx));
    click(cx, "rail-usage-0");
    draw(cx);
    assert_eq!(usage_popover(&shell, cx), Some(0));
    click(cx, "usage-link");
    draw(cx);
    assert_eq!(usage_popover(&shell, cx), None, "the popover closes");
    let page = shell.read_with(cx, |shell, _| shell.model().navigation().page);
    assert_eq!(page, crate::model::navigation::Page::Settings);
    let section = shell.read_with(cx, |shell, _| shell.settings.section);
    assert_eq!(
        section,
        crate::model::settings_sections::SettingsSection::Agents
    );
}

#[gpui::test]
fn the_agent_accounts_setup_row_opens_agents_and_accounts(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    shell.update(cx, |shell, cx| {
        shell.model.open_page(crate::model::navigation::Page::Setup);
        cx.notify();
    });
    draw(cx);
    click(cx, "setup-step-0");
    draw(cx);
    let page = shell.read_with(cx, |shell, _| shell.model().navigation().page);
    assert_eq!(page, crate::model::navigation::Page::Settings);
    let section = shell.read_with(cx, |shell, _| shell.settings.section);
    assert_eq!(
        section,
        crate::model::settings_sections::SettingsSection::Agents
    );
}

/// The rows of the open Status bar menu: `None` for the heading, the item for each other row.
fn status_menu_rows(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Vec<Option<StatusItem>> {
    shell.read_with(cx, |shell, _| {
        match shell.dialogs.menu.as_ref().map(|open| &open.target) {
            Some(MenuTarget::StatusItems(rows)) => rows.clone(),
            _ => Vec::new(),
        }
    })
}

#[gpui::test]
fn right_clicking_the_status_bar_opens_a_checkable_row_per_item(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    let hosts = cx
        .debug_bounds("status-hosts")
        .expect("the hosts item is drawn");
    cx.simulate_mouse_down(hosts.center(), MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(hosts.center(), MouseButton::Right, Modifiers::default());
    draw(cx);
    let rows = status_menu_rows(&shell, cx);
    // A heading, then the five items of sample data; the service item needs a service.
    assert_eq!(rows.len(), 6);
    assert_eq!(rows.iter().flatten().count(), 5);
    assert!(cx.debug_bounds("menu-panel").is_some());
}

#[gpui::test]
fn the_status_bar_keeps_agents_left_and_the_other_items_right_in_order(cx: &mut TestAppContext) {
    setup(cx);
    let (_shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    let agents = cx
        .debug_bounds("status-agents")
        .expect("the agent status item is drawn");
    let memory = cx
        .debug_bounds("status-memory")
        .expect("the memory item is drawn");
    let terminals = cx
        .debug_bounds("status-terminals")
        .expect("the terminals item is drawn");
    let ports = cx
        .debug_bounds("status-ports")
        .expect("the ports item is drawn");
    let hosts = cx
        .debug_bounds("status-hosts")
        .expect("the hosts item is drawn");
    assert!(agents.right() <= memory.left(), "agent status stays left");
    assert!(memory.right() <= terminals.left(), "memory comes first");
    assert!(terminals.right() <= ports.left(), "terminals before ports");
    assert!(ports.right() <= hosts.left(), "ports before hosts");
}

#[gpui::test]
fn choosing_a_row_hides_that_item_and_closes_the_menu(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    shell.update_in(cx, |shell, window, cx| {
        shell.open_status_menu(point(px(40.), px(40.)), window, cx);
    });
    draw(cx);
    // The first item is the active row, so Enter chooses it.
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(!shell.read_with(cx, |shell, _| {
        shell.model().status_items().is_shown(StatusItem::Agents)
    }));
    assert!(
        cx.debug_bounds("status-agents").is_none(),
        "the hidden item leaves the bar"
    );
    assert!(cx.debug_bounds("status-memory").is_some());
    assert!(shell.read_with(cx, |shell, _| shell.dialogs.menu.is_none()));
}

#[gpui::test]
fn the_menu_key_on_the_status_bar_opens_the_visibility_menu(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    cx.update(|window, cx| {
        let focus = shell.read(cx).zones.get(Zone::StatusBar).clone();
        window.focus(&focus, cx);
    });
    draw(cx);
    cx.simulate_keystrokes("menu");
    draw(cx);
    assert!(!status_menu_rows(&shell, cx).is_empty());
}

#[gpui::test]
fn a_command_run_from_the_palette_comes_back_under_recent(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    cx.simulate_input("theme");
    draw(cx);
    cx.simulate_keystrokes("enter");
    draw(cx);
    cx.simulate_keystrokes(palette_key());
    draw(cx);
    let first = shell.read_with(cx, |shell, _| {
        let palette = shell.model().palette().expect("the palette is open");
        let found = palette.matches().first().expect("a recent row is listed");
        let item = &palette.items()[found.item];
        (item.group, item.title.clone())
    });
    assert_eq!(first, (PaletteGroup::Recent, "Toggle theme".to_owned()));
}

fn quick_open_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-p"
    } else {
        "ctrl-p"
    }
}

#[gpui::test]
fn mod_p_opens_the_palette_in_go_to_file_mode_and_escape_closes_it(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    draw(cx);
    cx.simulate_keystrokes(quick_open_key());
    draw(cx);
    let mode = shell.read_with(cx, |shell, _| {
        shell.model().palette().map(PaletteModel::mode)
    });
    assert_eq!(mode, Some(PaletteMode::GoToFile));
    assert!(
        cx.debug_bounds("palette-mode").is_some(),
        "the mode label is drawn"
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(palette_query(&shell, cx), None);
}

#[gpui::test]
fn the_mode_switch_shows_the_teams_sidebar_and_the_bot_teams_home(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-mode");
    assert_eq!(navigation(&shell, cx), (Mode::BotTeams, Page::Home));
    shell.read_with(cx, |shell, _| {
        assert!(matches!(shell.model().sidebar(), SidebarContent::BotTeams));
        assert_eq!(shell.model().canvas(), Canvas::Home(Mode::BotTeams));
        assert!(
            shell.model().sidebar_inline(),
            "the Sidebar stays for Bot Teams"
        );
    });
    draw(cx);
}

#[gpui::test]
fn the_mode_button_switches_from_the_keyboard_and_keeps_focus(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    let button = shell.read_with(cx, |shell, _| shell.rail.focus_target().clone());
    cx.update(|window, cx| window.focus(&button, cx));
    cx.run_until_parked();
    draw(cx);
    press_key(cx, "enter");
    assert_eq!(navigation(&shell, cx).0, Mode::BotTeams);
    assert!(cx.update(|window, _| button.is_focused(window)));
    press_key(cx, "space");
    assert_eq!(navigation(&shell, cx).0, Mode::Workspaces);
}

#[gpui::test]
fn a_team_page_is_drawn_with_the_sidebar_open(cx: &mut TestAppContext) {
    setup(cx);
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-mode");
    shell.update(cx, |shell, cx| {
        shell.model.open_team_page(TeamPage::Board(TeamId(1)));
        cx.notify();
    });
    draw(cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.model().canvas(),
            Canvas::Team(TeamPage::Board(TeamId(1)))
        );
        assert!(shell.model().sidebar_inline());
    });
}
