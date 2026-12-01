//! The usage popover's footer link opens Settings at Agents and closes the popover (A102, D-AC-06). No usage page exists in the
//! app yet, so the link reaches the accounts list the design keeps beside it.

use gpui::{Entity, TestAppContext, VisualTestContext};
use massorca_ui::{Appearance, Theme};

use crate::data::SampleDataSource;
use crate::model::navigation::Page;
use crate::model::settings_sections::SettingsSection;
use crate::model::teams::SampleTeamsSource;
use crate::shell::service_tests::{click, draw};
use crate::shell::{Shell, bind_keys};

fn open_popover(shell: &Entity<Shell>, cx: &mut VisualTestContext) -> Option<usize> {
    shell.read_with(cx, |shell, _| shell.model().usage_popover())
}

#[gpui::test]
fn the_usage_page_link_opens_settings_at_agents_and_closes_the_popover(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
    let (shell, cx) = cx.add_window_view(|window, cx| {
        Shell::new(&SampleDataSource, &SampleTeamsSource, window, cx)
    });
    click(cx, "rail-usage-0");
    draw(cx);
    assert_eq!(open_popover(&shell, cx), Some(0));
    click(cx, "usage-link");
    draw(cx);
    assert_eq!(open_popover(&shell, cx), None, "the popover closes");
    let page = shell.read_with(cx, |shell, _| shell.model().navigation().page);
    assert_eq!(page, Page::Settings);
    let section = shell.read_with(cx, |shell, _| shell.settings.section);
    assert_eq!(section, SettingsSection::Agents);
}
