//! Element tests of the icon each Marketplace surface draws: the listed logo, the agent's own mark, or the icon of the
//! item's kind. A scripted service answers the logo requests; the card's kind icon has no selector, so a card that draws
//! neither a logo nor a mark is checked by the two absences.

use super::extension_tests::{
    agent_package, catalogue_package, installed_agent, installed_package,
};
use super::installed::listing_of_app;
use super::item_images_tests::{asset, catalogue, discover, open_notes_page, package, png};
use crate::model::marketplace::{AppRow, ItemKind};
use crate::model::navigation::MarketplacePage;
use crate::service::{Command, ExtensionCommand, ExtensionsRead, StoreUpdate};
use crate::shell::service_tests::{Rig, draw, rig};
use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::extensions::{
    Banner, BannerExample, ExtensionItem, ExtensionState,
};

/// An agent's package, listing its logo at `logo` when one is given.
fn agent_item(logo: Option<&str>) -> ExtensionItem {
    let mut item = agent_package("claude", ExtensionState::Available);
    item.listing.logo = logo.map(str::to_owned);
    item
}

/// A tool's package, listing its logo at `logo` when one is given.
fn tool_item(logo: Option<&str>) -> ExtensionItem {
    let mut item = package("1.0.0", logo, None);
    item.listing.category = "tools".to_owned();
    item
}

/// The package with one mention prompt, so that its item page draws the banner.
fn with_example(mut item: ExtensionItem) -> ExtensionItem {
    item.listing.banner = Some(Banner {
        examples: vec![BannerExample {
            kind: "mention".to_owned(),
            caption: "@Notes summarise my notes".to_owned(),
            ..crate::service::fixtures::base_banner_example()
        }],
        ..crate::service::fixtures::base_banner()
    });
    item
}

/// Answers the service's one logo request at `path` with a one-pixel PNG, then draws the answer.
fn answer_logo(rig: &mut Rig, cx: &mut VisualTestContext, path: &str) {
    let reply = loop {
        match rig.script.next() {
            Some(Command::Extension(ExtensionCommand::Asset { params, reply })) => {
                assert_eq!(params.path, path);
                break reply;
            }
            // A page starts other reads first, such as the skills and services of Your apps; those are not the logo's.
            Some(_) => {}
            None => panic!("the surface asks the service for its logo"),
        }
    };
    let _ = reply.send(Ok(asset(path, &png())));
    cx.run_until_parked();
    draw(cx);
}

/// Lists `packages` as installed, then opens the Installed page and draws it.
fn open_installed(rig: &Rig, cx: &mut VisualTestContext, packages: Vec<ExtensionItem>) {
    rig.updates
        .send(StoreUpdate::Extensions(ExtensionsRead {
            number: 1,
            installed: Ok(packages),
            catalogue: Ok(Vec::new()),
            history: Default::default(),
        }))
        .expect("the store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Installed, cx)
    });
    draw(cx);
}

/// The debug selector of one part of the installed row of the package named "Notes", such as `row-logo:<row>`.
fn row_part(rig: &Rig, cx: &mut VisualTestContext, part: &str) -> &'static str {
    let id = rig
        .shell
        .read_with(cx, |shell, _| {
            shell
                .model()
                .marketplace()
                .items
                .iter()
                .find(|item| item.name == "Notes")
                .map(|item| item.id.0)
        })
        .expect("the package is listed");
    // The test API takes selectors that live for the whole program.
    Box::leak(format!("{part}:marketplace-row-{id}").into_boxed_str())
}

#[gpui::test]
fn a_card_of_an_agent_with_a_logo_draws_the_logo_and_not_the_mark(cx: &mut TestAppContext) {
    let (mut rig, cx) = discover(cx, vec![agent_item(Some("logo.png"))]);
    cx.run_until_parked();
    answer_logo(&mut rig, cx, "logo.png");
    assert!(
        cx.debug_bounds("card-logo").is_some(),
        "the listed logo is drawn"
    );
    assert!(
        cx.debug_bounds("card-agent").is_none(),
        "the agent mark makes way for the logo"
    );
}

#[gpui::test]
fn a_card_of_an_agent_without_a_logo_draws_its_mark(cx: &mut TestAppContext) {
    let (_rig, cx) = discover(cx, vec![agent_item(None)]);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("card-agent").is_some(),
        "the agent's mark is drawn"
    );
    assert!(cx.debug_bounds("card-logo").is_none(), "no logo is drawn");
}

#[gpui::test]
fn a_card_of_a_tool_without_a_logo_draws_neither_mark_nor_logo(cx: &mut TestAppContext) {
    let (_rig, cx) = discover(cx, vec![tool_item(None)]);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("card-agent").is_none(),
        "a tool has no agent mark"
    );
    assert!(cx.debug_bounds("card-logo").is_none(), "no logo is drawn");
}

#[gpui::test]
fn an_agent_item_page_draws_its_logo_in_the_header_and_not_its_mark(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![agent_item(Some("logo.png"))]);
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    answer_logo(&mut rig, cx, "logo.png");
    assert!(
        cx.debug_bounds("marketplace-header-logo").is_some(),
        "the logo is drawn in the header"
    );
    assert!(
        cx.debug_bounds("marketplace-header-agent").is_none(),
        "the agent mark makes way for the logo"
    );
}

#[gpui::test]
fn an_agent_item_page_without_a_logo_draws_its_mark_in_the_header(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![agent_item(None)]);
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("marketplace-header-agent").is_some(),
        "the agent's mark is drawn in the header"
    );
    assert!(
        cx.debug_bounds("marketplace-header-logo").is_none(),
        "no logo is drawn"
    );
}

#[gpui::test]
fn a_tool_item_page_without_a_logo_draws_the_kind_icon_in_the_header(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![tool_item(None)]);
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("marketplace-header-icon").is_some(),
        "the kind icon is drawn in the header"
    );
    assert!(
        cx.debug_bounds("marketplace-header-agent").is_none(),
        "a tool has no agent mark"
    );
}

#[gpui::test]
fn an_agent_banner_draws_its_logo_in_its_tag_when_it_has_one(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    catalogue(
        &rig,
        cx,
        1,
        vec![with_example(agent_item(Some("logo.png")))],
    );
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    answer_logo(&mut rig, cx, "logo.png");
    assert!(
        cx.debug_bounds("invocation-logo-0").is_some(),
        "the logo is the banner's tag mark"
    );
    assert!(
        cx.debug_bounds("invocation-agent-0").is_none(),
        "the agent mark makes way for the logo"
    );
}

#[gpui::test]
fn an_agent_banner_without_a_logo_draws_its_mark_in_its_tag(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![with_example(agent_item(None))]);
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("invocation-agent-0").is_some(),
        "the agent's mark is the banner's tag mark"
    );
    assert!(
        cx.debug_bounds("invocation-logo-0").is_none(),
        "no logo is drawn"
    );
}

#[gpui::test]
fn a_tool_banner_without_a_logo_draws_the_kind_icon_in_its_tag(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![with_example(tool_item(None))]);
    open_notes_page(&rig, cx);
    draw(cx);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("invocation-icon-0").is_some(),
        "the kind icon is the banner's tag mark"
    );
    assert!(
        cx.debug_bounds("invocation-agent-0").is_none(),
        "a tool has no agent mark"
    );
}

#[gpui::test]
fn an_installed_agent_draws_its_logo_in_its_row_when_it_has_one(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    let mut item = installed_agent("claude", true);
    item.listing.logo = Some("logo.png".to_owned());
    open_installed(&rig, cx, vec![item]);
    cx.run_until_parked();
    answer_logo(&mut rig, cx, "logo.png");
    let (logo, agent) = (
        row_part(&rig, cx, "row-logo"),
        row_part(&rig, cx, "row-agent"),
    );
    assert!(
        cx.debug_bounds(logo).is_some(),
        "the logo is drawn in the row's plate"
    );
    assert!(
        cx.debug_bounds(agent).is_none(),
        "the agent mark makes way for the logo"
    );
}

#[gpui::test]
fn an_installed_agent_without_a_logo_draws_its_mark_in_its_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    open_installed(&rig, cx, vec![installed_agent("claude", true)]);
    cx.run_until_parked();
    draw(cx);
    let (agent, logo) = (
        row_part(&rig, cx, "row-agent"),
        row_part(&rig, cx, "row-logo"),
    );
    assert!(
        cx.debug_bounds(agent).is_some(),
        "the agent's mark is drawn in the row's plate"
    );
    assert!(cx.debug_bounds(logo).is_none(), "no logo is drawn");
}

#[gpui::test]
fn an_installed_tool_without_a_logo_draws_the_kind_icon_in_its_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    let mut item = installed_package(true);
    item.listing.category = "tools".to_owned();
    open_installed(&rig, cx, vec![item]);
    cx.run_until_parked();
    draw(cx);
    let (icon, agent) = (
        row_part(&rig, cx, "row-icon"),
        row_part(&rig, cx, "row-agent"),
    );
    assert!(
        cx.debug_bounds(icon).is_some(),
        "the kind icon is drawn in the row's plate"
    );
    assert!(cx.debug_bounds(agent).is_none(), "a tool has no agent mark");
}

#[gpui::test]
fn an_app_joins_the_listing_whose_package_id_is_its_own_id(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[]);
    catalogue(&rig, cx, 1, vec![catalogue_package()]);
    let items = rig
        .shell
        .read_with(cx, |shell, _| shell.model().marketplace().items.clone());
    let app = |key: &str| AppRow {
        kind: ItemKind::Service,
        key: key.to_owned(),
        name: "Notes".to_owned(),
        detail: String::new(),
        status: "Connected",
        action: None,
    };
    let joined = listing_of_app(&items, &app("service:acme.notes"))
        .expect("the service's package is listed");
    assert_eq!(joined.name, "Notes", "the app joins its package's listing");
    assert!(
        listing_of_app(&items, &app("service:acme.other")).is_none(),
        "an app whose package is not listed joins nothing"
    );
    assert!(
        listing_of_app(&items, &app("skill:acme.notes-draft")).is_none(),
        "a skill is not joined to a package with a longer id"
    );
}
