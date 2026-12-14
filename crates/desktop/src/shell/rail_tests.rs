//! The mark each desktop agent draws on the rail, the sidebar and the Marketplace cards: one mark per agent.

use massorca_ui::components::agent_icon::AgentKind;
use massorca_ui::{Appearance, Theme};

use super::Shell;
use super::bind_keys;
use super::rail::{agent_kind, mode_button_active};
use crate::data::SampleDataSource;
use crate::model::marketplace::MarketplaceItemId;
use crate::model::navigation::{MarketplacePage, Page};
use crate::model::shell::Agent;
use crate::model::teams::{ProjectId, SampleTeamsSource, TeamId, TeamPage};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

#[test]
fn each_desktop_agent_draws_its_own_mark() {
    assert_eq!(agent_kind(Agent::Claude), AgentKind::Claude);
    assert_eq!(agent_kind(Agent::Codex), AgentKind::Codex);
    assert_eq!(agent_kind(Agent::Antigravity), AgentKind::Antigravity);
    assert_eq!(agent_kind(Agent::GentleShell), AgentKind::GentleShell);
    assert_eq!(agent_kind(Agent::Gemini), AgentKind::Gemini);
    assert_eq!(agent_kind(Agent::OpenCode), AgentKind::OpenCode);
    assert_eq!(agent_kind(Agent::Cursor), AgentKind::Cursor);
    assert_eq!(agent_kind(Agent::Unknown), AgentKind::Unknown);
}

#[test]
fn mode_button_active_only_on_workspaces_or_bot_teams_pages() {
    assert!(mode_button_active(Page::Home));
    assert!(mode_button_active(Page::Team(TeamPage::Board(TeamId(1)))));
    assert!(mode_button_active(Page::Team(TeamPage::Conference(
        TeamId(1)
    ))));
    assert!(mode_button_active(Page::Team(TeamPage::Project(
        TeamId(1),
        ProjectId(1),
    ))));

    for inactive in [
        Page::Tasks,
        Page::Calendar,
        Page::Marketplace(MarketplacePage::Discover),
        Page::Marketplace(MarketplacePage::Installed),
        Page::Marketplace(MarketplacePage::Updates),
        Page::Marketplace(MarketplacePage::Item(MarketplaceItemId(1))),
        Page::Settings,
        Page::Pairing,
        Page::Setup,
        Page::Automations,
        Page::Teamwork,
    ] {
        assert!(
            !mode_button_active(inactive),
            "mode button must not be active on {inactive:?}"
        );
    }
}

fn setup_shell(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
    cx.add_window_view(|window, cx| Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx))
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    draw(cx);
}

fn assert_active_bar(cx: &mut VisualTestContext, expected: Option<&'static str>) {
    for selector in [
        "rail-mode-active",
        "rail-tasks-active",
        "rail-calendar-active",
        "rail-marketplace-active",
        "rail-settings-active",
    ] {
        if Some(selector) == expected {
            assert!(
                cx.debug_bounds(selector).is_some(),
                "expected {selector} to be active"
            );
        } else {
            assert!(
                cx.debug_bounds(selector).is_none(),
                "expected {selector} to be inactive"
            );
        }
    }
}

#[gpui::test]
fn rail_active_indicator_follows_active_page_exclusively(cx: &mut TestAppContext) {
    let (shell, cx) = setup_shell(cx);
    draw(cx);

    // Workspaces home lights only the mode button.
    assert_active_bar(cx, Some("rail-mode-active"));

    // Opening Tasks, Calendar, Marketplace, or Settings clears the mode active indicator.
    click(cx, "rail-tasks");
    assert_active_bar(cx, Some("rail-tasks-active"));

    click(cx, "rail-calendar");
    assert_active_bar(cx, Some("rail-calendar-active"));

    click(cx, "rail-marketplace");
    assert_active_bar(cx, Some("rail-marketplace-active"));

    // Marketplace subviews keep Marketplace lit and mode inactive.
    shell.update(cx, |shell, cx| {
        shell
            .model
            .open_page(Page::Marketplace(MarketplacePage::Installed));
        cx.notify();
    });
    draw(cx);
    assert_active_bar(cx, Some("rail-marketplace-active"));

    click(cx, "rail-settings");
    assert_active_bar(cx, Some("rail-settings-active"));

    // Non-rail full pages (Automations, Setup, Pairing) clear all rail active bars including mode.
    for page in [Page::Automations, Page::Setup, Page::Pairing] {
        shell.update(cx, |shell, cx| {
            shell.model.open_page(page);
            cx.notify();
        });
        draw(cx);
        assert_active_bar(cx, None);
    }

    // Returning home via mode button restores mode active indicator; switching to Bot Teams keeps it active.
    click(cx, "rail-mode");
    assert_active_bar(cx, Some("rail-mode-active"));

    click(cx, "rail-mode");
    assert_active_bar(cx, Some("rail-mode-active"));

    // Bot Teams pages keep the mode indicator active, and switching to Tasks clears it again.
    shell.update(cx, |shell, cx| {
        shell.model.open_team_page(TeamPage::Board(TeamId(1)));
        cx.notify();
    });
    draw(cx);
    assert_active_bar(cx, Some("rail-mode-active"));

    click(cx, "rail-tasks");
    assert_active_bar(cx, Some("rail-tasks-active"));
}
