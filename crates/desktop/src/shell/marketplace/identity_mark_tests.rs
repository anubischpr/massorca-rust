//! Element tests of the icon each Marketplace surface draws: the listed logo, the agent's own mark, or the icon of the
//! item's kind. A scripted service answers the logo requests; the card's kind icon has no selector, so a card that draws
//! neither a logo nor a mark is checked by the two absences.

use super::catalogue::listing_for;
use super::extension_tests::{
    agent_package, catalogue_package, installed_agent, installed_package,
};
use super::item_images_tests::{asset, catalogue, discover, open_notes_page, package, png};
use crate::model::marketplace::ItemKind;
use crate::model::navigation::MarketplacePage;
use crate::service::{
    Command, ExtensionCommand, ExtensionsRead, PlacementAnswer, PlacementCall, PlacementOutcome,
    ServicesCommand, SkillsListing, SkillsRead, StoreUpdate,
};
use crate::shell::service_tests::{Rig, draw, rig};
use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::extensions::{
    Banner, BannerExample, ExtensionItem, ExtensionState,
};
use massorca_protocol::methods::hosted_services::{
    ServiceList, ServiceSource, ServiceState, ServiceStatus,
};
use massorca_protocol::methods::skill_bundled::BundledSkill;
use massorca_protocol::methods::skills::SkillDiscovery;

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
    let joined = listing_for(&items, "acme.notes").expect("the package is listed");
    assert_eq!(joined.name, "Notes", "the app joins its package's listing");
    assert!(
        listing_for(&items, "acme.other").is_none(),
        "an app whose package is not listed joins nothing"
    );
}

/// A connected service as the host reports it, stored by MassOrca and named by its id.
fn connected(id: &str) -> ServiceStatus {
    ServiceStatus {
        service: id.to_owned(),
        name: id.to_owned(),
        state: ServiceState::Connected,
        source: ServiceSource::Stored,
        cli_installed: Some(true),
        ..crate::service::fixtures::base_service_status()
    }
}

/// Draws the page, then answers the reads it starts as the service would: the Services status from `services`, the
/// bundled skill list from `skills`, and each listed image with a one-pixel PNG. Then draws the answers.
fn settle(
    rig: &mut Rig,
    cx: &mut VisualTestContext,
    services: &[ServiceStatus],
    skills: &[BundledSkill],
) {
    draw(cx);
    cx.run_until_parked();
    while let Some(command) = rig.script.next() {
        match command {
            Command::HostedServices {
                host: None,
                command: ServicesCommand::Status { reply },
            } => {
                let _ = reply.send(Ok(ServiceList {
                    services: services.to_vec(),
                }));
            }
            Command::SkillPlacement {
                request,
                call: PlacementCall::BundledList,
            } => {
                rig.updates
                    .send(StoreUpdate::SkillPlacement(PlacementAnswer {
                        request,
                        outcome: PlacementOutcome::Bundled(skills.to_vec()),
                    }))
                    .expect("the store listens");
            }
            Command::Skills { request, .. } => {
                rig.updates
                    .send(StoreUpdate::Skills(SkillsRead {
                        host: None,
                        request,
                        listing: SkillsListing::Found(SkillDiscovery {
                            skills: Vec::new(),
                            sources: Vec::new(),
                            ..crate::service::fixtures::base_skill_discovery()
                        }),
                    }))
                    .expect("the store listens");
            }
            Command::Extension(ExtensionCommand::Asset { params, reply }) => {
                let _ = reply.send(Ok(asset(&params.path, &png())));
            }
            _ => {}
        }
    }
    cx.run_until_parked();
    draw(cx);
}

/// Lists `packages` in the catalogue and `services` on this computer, then opens the Installed page, where Your apps
/// draws the connected services beside the installed packages.
fn open_your_apps(
    rig: &mut Rig,
    cx: &mut VisualTestContext,
    packages: Vec<ExtensionItem>,
    services: Vec<ServiceStatus>,
) {
    catalogue(rig, cx, 1, packages);
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Category(ItemKind::Service), cx)
    });
    settle(rig, cx, &services, &[]);
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Installed, cx)
    });
    settle(rig, cx, &services, &[]);
}

/// The debug selector of one part of the Your apps row of the service `service`, such as `row-logo:<row>`.
fn app_part(part: &str, service: &str) -> &'static str {
    // The test API takes selectors that live for the whole program.
    Box::leak(format!("{part}:marketplace-app-service:{service}").into_boxed_str())
}

#[gpui::test]
fn a_provider_service_without_a_listed_logo_draws_no_icon_in_your_apps(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    open_your_apps(&mut rig, cx, Vec::new(), vec![connected("github")]);
    let (empty, icon) = (
        app_part("row-empty", "github"),
        app_part("row-icon", "github"),
    );
    assert!(
        cx.debug_bounds(empty).is_some(),
        "the plate is drawn empty until the provider lists its logo"
    );
    assert!(
        cx.debug_bounds(icon).is_none(),
        "no generic server icon is drawn for a provider"
    );
}

#[gpui::test]
fn a_custom_service_without_a_logo_draws_the_server_icon_in_your_apps(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    open_your_apps(&mut rig, cx, Vec::new(), vec![connected("acme-cloud")]);
    assert!(
        cx.debug_bounds(app_part("row-icon", "acme-cloud"))
            .is_some(),
        "a custom service keeps the server icon"
    );
    assert!(
        cx.debug_bounds(app_part("row-empty", "acme-cloud"))
            .is_none(),
        "a custom service is not left empty"
    );
}

#[gpui::test]
fn a_provider_service_draws_its_listed_logo_in_your_apps(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    let mut provider = package("1.0.0", Some("github.svg"), None);
    provider.id = "github".to_owned();
    open_your_apps(&mut rig, cx, vec![provider], vec![connected("github")]);
    assert!(
        cx.debug_bounds(app_part("row-logo", "github")).is_some(),
        "the provider's listed logo is drawn in its row"
    );
    assert!(
        cx.debug_bounds(app_part("row-empty", "github")).is_none(),
        "a listed logo leaves no empty plate"
    );
}

/// The MassOrca skill's icon as the host sends it: SVG markup in one ink.
const SKILL_MARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="currentColor" d="M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20z"/></svg>"##;

/// A bundled skill as the host ships it, with the icon the test gives it.
fn bundled_skill(icon: Option<&str>) -> BundledSkill {
    BundledSkill {
        name: "massorca".to_owned(),
        icon: icon.map(str::to_owned),
        ..crate::service::fixtures::base_bundled_skill()
    }
}

/// Opens the Skills category, which lists the skills the host ships once the placement read answers them.
fn open_skills(rig: &mut Rig, cx: &mut VisualTestContext, skills: Vec<BundledSkill>) {
    rig.shell.update(cx, |shell, cx| {
        shell.open_marketplace(MarketplacePage::Category(ItemKind::Skill), cx)
    });
    settle(rig, cx, &[], &skills);
}

#[gpui::test]
fn a_bundled_skill_draws_its_own_icon_in_its_row(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    open_skills(&mut rig, cx, vec![bundled_skill(Some(SKILL_MARK))]);
    assert!(
        cx.debug_bounds("marketplace-row-logo").is_some(),
        "the skill's own icon is drawn in its row, decoded from the host's markup"
    );
}

#[gpui::test]
fn a_bundled_skill_without_an_icon_draws_no_logo(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    open_skills(&mut rig, cx, vec![bundled_skill(None)]);
    assert!(
        cx.debug_bounds("marketplace-row-logo").is_none(),
        "a skill the host sends no icon for draws the skill icon, not a logo"
    );
}
