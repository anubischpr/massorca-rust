//! The catalogue: its left navigation, and the cards of Discover, Installed, Updates and each
//! category (teams-extensions-settings.md 7.1 and 7.4).

use super::MarketplaceFrame;
use super::host_pick::host_picker_row;
use super::installed;
use super::item::problem_banner;
use super::item_images;
use super::more_menu::{self, MoreMenu};
use super::skills;
use crate::model::agent_sessions::agent_of_kind;
use crate::model::marketplace::{
    ItemKind, ItemState, MarketplaceItem, count_line, counts, heading, intro, listed,
    no_match_text, problem_alert,
};
use crate::model::navigation::MarketplacePage;
use crate::shell::Shell;
use crate::shell::rail;
use gpui::{
    AnyElement, App, ImageSource, IntoElement, ParentElement, Role, SharedString, Styled,
    WeakEntity, Window, div, img, prelude::*, px,
};
use massorca_ui::components::agent_icon::{AgentIconSize, AgentKind};
use massorca_ui::components::badge::Badge;
use massorca_ui::components::button::{Button, ButtonVariant};
use massorca_ui::components::empty_state::EmptyState;
use massorca_ui::components::extension_card::{ExtensionAction, ExtensionCard, ExtensionState};
use massorca_ui::components::icon_button::{IconButton, IconButtonVariant};
use massorca_ui::components::list_row::{ListRow, RowLeading};
use massorca_ui::components::menu::{MenuEntry, MenuItem};
use massorca_ui::tokens::{
    SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_6, TYPE_BODY_SM, TYPE_HEADING, TYPE_LABEL,
    TYPE_TITLE_SM,
};
use massorca_ui::{ActiveTheme, IconName, TextStyled};

/// The width of the left navigation (teams-extensions-settings.md 6.1, layout.settings.nav).
const NAV_WIDTH: f32 = 232.0;
/// A catalogue card is at least this wide (teams-extensions-settings.md 7.1).
const CARD_WIDTH: f32 = 280.0;
/// The search field of the catalogue (teams-extensions-settings.md 7.1: 280 px).
const SEARCH_WIDTH: f32 = 280.0;

/// The Lucide icon of each kind of item.
pub(super) fn kind_icon(kind: ItemKind) -> IconName {
    match kind {
        ItemKind::Extension => IconName::Puzzle,
        ItemKind::Tool => IconName::Terminal,
        ItemKind::Agent => IconName::Bot,
        ItemKind::Skill => IconName::WandSparkles,
        ItemKind::Service => IconName::Server,
        ItemKind::Theme => IconName::Palette,
    }
}

/// One row of the left navigation: what it opens and what it counts.
struct NavEntry {
    id: &'static str,
    label: &'static str,
    icon: IconName,
    page: MarketplacePage,
    count: Option<usize>,
}

/// The left navigation: Discover, Installed and Updates with their counts, then the categories.
pub(super) fn nav_column(
    frame: &MarketplaceFrame,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (listed_installed, updates) = counts(&frame.snapshot);
    // Your apps: the installed skills and services are listed beside the packages, so they count too.
    let installed = listed_installed + frame.apps.rows.len();
    let theme = *cx.theme();
    let mut entries = vec![
        NavEntry {
            id: "marketplace-nav-discover",
            label: "Discover",
            icon: IconName::Store,
            page: MarketplacePage::Discover,
            count: None,
        },
        NavEntry {
            id: "marketplace-nav-installed",
            label: "Installed",
            icon: IconName::CircleCheck,
            page: MarketplacePage::Installed,
            count: Some(installed),
        },
        NavEntry {
            id: "marketplace-nav-updates",
            label: "Updates",
            icon: IconName::RefreshCw,
            page: MarketplacePage::Updates,
            count: Some(updates),
        },
    ];
    for kind in ItemKind::ALL {
        entries.push(NavEntry {
            id: category_id(kind),
            label: kind.plural(),
            icon: kind_icon(kind),
            page: MarketplacePage::Category(kind),
            count: None,
        });
    }
    let mut column = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .w(px(NAV_WIDTH))
        .flex_none()
        .min_h_0()
        .p(px(SPACE_4))
        .border_r_1()
        .border_color(theme.palette.border.subtle);
    for (index, entry) in entries.into_iter().enumerate() {
        if index == 3 {
            column = column.child(
                div()
                    .pt(px(SPACE_4))
                    .text_style(TYPE_LABEL)
                    .text_color(theme.palette.text.tertiary)
                    .child("Categories"),
            );
        }
        column = column.child(nav_row(frame, entry, window, cx));
    }
    column.into_any_element()
}

/// The selector id of a category's row.
fn category_id(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Extension => "marketplace-nav-extensions",
        ItemKind::Tool => "marketplace-nav-tools",
        ItemKind::Agent => "marketplace-nav-agents",
        ItemKind::Skill => "marketplace-nav-skills",
        ItemKind::Service => "marketplace-nav-services",
        ItemKind::Theme => "marketplace-nav-themes",
    }
}

/// One row of the left navigation; a press opens its view.
fn nav_row(
    frame: &MarketplaceFrame,
    entry: NavEntry,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let key = SharedString::from(entry.id);
    let focus = window
        .use_keyed_state(key.clone(), cx, |_, cx| cx.focus_handle())
        .read(cx)
        .clone();
    let mut row = ListRow::new(key, entry.label)
        .leading(RowLeading::Icon(entry.icon))
        .selected(entry.page == frame.page)
        .focus_handle(focus)
        .tab_stop(true);
    if let Some(count) = entry.count {
        row = row.trailing(Badge::count(u32::try_from(count).unwrap_or(u32::MAX)));
    }
    let shell = frame.shell.clone();
    let page = entry.page;
    div()
        .debug_selector(move || entry.id.to_owned())
        .child(row.on_click(move |_, _, cx| {
            let _ = shell.update(cx, |shell, cx| shell.open_marketplace(page, cx));
        }))
        .into_any_element()
}

/// The words of the empty state of a view: the search that matched nothing, or the view itself.
pub(super) fn empty_copy(page: MarketplacePage, query: &str) -> (String, &'static str) {
    if !query.trim().is_empty() {
        return (
            no_match_text(query),
            "Try a word from the name, the publisher or the description.",
        );
    }
    match page {
        MarketplacePage::Installed => (
            "Nothing installed yet".to_owned(),
            "Items you install from Discover show here.",
        ),
        MarketplacePage::Updates => (
            "No updates waiting".to_owned(),
            "Installed items show here when a newer version is ready.",
        ),
        _ => (
            "Nothing to show yet".to_owned(),
            "Extensions, agents, skills and services from your sources show here.",
        ),
    }
}

/// The cards of some items in a wrapping grid, each with the alert of its problem above it.
fn card_grid(frame: &MarketplaceFrame, items: &[&MarketplaceItem], cx: &mut App) -> AnyElement {
    let mut grid = div().flex().flex_wrap().gap(px(SPACE_4));
    for item in items {
        let key = item.id.0;
        let mut cell = div()
            .w(px(CARD_WIDTH))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .debug_selector(move || format!("marketplace-item-{key}"));
        if let Some(alert) = problem_alert(item) {
            cell = cell.child(problem_banner(item.id, &alert));
        }
        grid = grid.child(cell.child(card(frame, item, cx)));
    }
    grid.into_any_element()
}

/// The order of Discover's sections: agents first, then tools, then the other categories.
const DISCOVER_ORDER: [ItemKind; 6] = [
    ItemKind::Agent,
    ItemKind::Tool,
    ItemKind::Extension,
    ItemKind::Skill,
    ItemKind::Service,
    ItemKind::Theme,
];

/// Discover's cards under one heading per category, with its count; a category with no items has no section.
fn discover_groups(
    frame: &MarketplaceFrame,
    items: &[&MarketplaceItem],
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let mut groups = div().flex().flex_col().gap(px(SPACE_6));
    for kind in DISCOVER_ORDER {
        let members: Vec<&MarketplaceItem> = items
            .iter()
            .copied()
            .filter(|item| item.kind == kind)
            .collect();
        if members.is_empty() {
            continue;
        }
        let title = kind.plural();
        let heading = div()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .id(SharedString::from(format!("marketplace-group-{title}")))
                    .role(Role::Heading)
                    .aria_label(title)
                    .text_style(TYPE_TITLE_SM)
                    .text_color(p.text.primary)
                    .child(title),
            )
            .child(Badge::count(
                u32::try_from(members.len()).unwrap_or(u32::MAX),
            ));
        groups = groups.child(
            div()
                .debug_selector(move || format!("marketplace-group-{title}"))
                .flex()
                .flex_col()
                .gap(px(SPACE_3))
                .child(heading)
                .child(card_grid(frame, &members, cx)),
        );
    }
    groups.into_any_element()
}

/// The header, the search and the cards of one catalogue view.
pub(super) fn catalogue_view(
    frame: &MarketplaceFrame,
    page: MarketplacePage,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = *cx.theme();
    let p = &theme.palette;
    let items = listed(&frame.snapshot, page, &frame.query);
    let listed_apps = match page {
        MarketplacePage::Installed => {
            installed::matching_apps(&frame.apps.rows, &frame.query).len()
        }
        _ => 0,
    };
    let title = heading(page);
    let header = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .id("marketplace-heading")
                .role(Role::Heading)
                .aria_label(title)
                .text_style(TYPE_HEADING)
                .text_color(p.text.primary)
                .child(title),
        )
        .child(
            div()
                .text_style(TYPE_BODY_SM)
                .text_color(p.text.secondary)
                .child(intro(page)),
        );
    let mut toolbar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(SPACE_2))
        .child(div().w(px(SEARCH_WIDTH)).child(frame.search.clone()))
        .child(host_picker_row(frame, cx));
    if page == MarketplacePage::Updates && frame.can_check_all_updates {
        let shell = frame.shell.clone();
        let label = if frame.checking_updates {
            "Checking..."
        } else {
            "Check for updates"
        };
        toolbar = toolbar.child(
            Button::new("marketplace-check-updates", label)
                .variant(ButtonVariant::Secondary)
                .leading_icon(IconName::RefreshCw)
                .disabled(frame.checking_updates)
                .on_click(move |_, cx| {
                    let _ = shell.update(cx, |shell, cx| shell.check_marketplace_updates(None, cx));
                }),
        );
    }
    let toolbar = toolbar.child(add_extension(frame, window, cx)).child(
        div()
            .text_style(TYPE_BODY_SM)
            .text_color(p.text.tertiary)
            .child(count_line(items.len() + listed_apps)),
    );
    let body = match page {
        MarketplacePage::Installed => installed::installed_body(frame, &items, window, cx),
        _ if items.is_empty() => {
            let (title, explanation) = empty_copy(page, &frame.query);
            EmptyState::new("marketplace-empty", title)
                .explanation(explanation)
                .into_any_element()
        }
        MarketplacePage::Discover => discover_groups(frame, &items, cx),
        _ => card_grid(frame, &items, cx),
    };
    let column = div()
        .flex()
        .flex_col()
        .gap(px(SPACE_6))
        .min_w_0()
        .child(header)
        .child(toolbar);
    let column = if page == MarketplacePage::Category(ItemKind::Skill) {
        column.child(skills::skills_section(frame, cx))
    } else {
        column
    };
    column.child(body).into_any_element()
}

/// The Add extension split button: its main part opens the folder dialog, and its chevron opens More ways to add. The
/// artboard's Sources button has no service path yet, so the toolbar does not draw it.
fn add_extension(frame: &MarketplaceFrame, window: &mut Window, cx: &mut App) -> AnyElement {
    let shell = frame.shell.clone();
    let menu = window.use_keyed_state(SharedString::from("marketplace-add-menu"), cx, |_, _| {
        MoreMenu::default()
    });
    let main_shell = shell.clone();
    let main = Button::new("marketplace-add-extension", "Add extension")
        .variant(ButtonVariant::Primary)
        .leading_icon(IconName::Plus)
        .on_click(move |_, cx| {
            let _ = main_shell.update(cx, |shell, cx| shell.open_add_extension(cx));
        });
    let chevron_menu = menu.clone();
    let chevron = div()
        .flex_none()
        .debug_selector(|| "button:marketplace-add-more".to_owned())
        .child(
            IconButton::new(
                "marketplace-add-more",
                IconName::ChevronDown,
                "More ways to add",
            )
            .variant(IconButtonVariant::Ghost)
            .on_click(move |window, cx| {
                let on_choose = shell.clone();
                more_menu::open(
                    &chevron_menu,
                    shell.clone(),
                    add_menu_entries(),
                    move |row, window, cx| add_menu_chosen(&on_choose, row, window, cx),
                    window,
                    cx,
                );
            }),
        );
    let mut split = div()
        .relative()
        .flex()
        .items_center()
        .gap(px(SPACE_1))
        .child(main)
        .child(chevron);
    if let Some(overlay) = MoreMenu::overlay(&menu, cx) {
        split = split.child(div().absolute().child(overlay));
    }
    split.into_any_element()
}

/// The entries of More ways to add.
fn add_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuItem::new("From the Marketplace")
            .icon(IconName::Store)
            .into(),
        MenuItem::new("From a folder").icon(IconName::Folder).into(),
        MenuItem::new("From a file (.zip)")
            .icon(IconName::File)
            .into(),
        MenuItem::new("From a GitHub URL")
            .icon(IconName::GitBranch)
            .into(),
    ]
}

/// Runs the entry a choice names: the Marketplace catalogue, the folder dialog, the file picker, or the GitHub URL flow.
fn add_menu_chosen(shell: &WeakEntity<Shell>, row: usize, window: &mut Window, cx: &mut App) {
    let _ = shell.update(cx, |shell, cx| match row {
        0 => shell.open_marketplace(MarketplacePage::Discover, cx),
        1 => shell.open_add_extension(cx),
        2 => shell.pick_extension_file(window, cx),
        3 => shell.open_add_extension_git(cx),
        _ => {}
    });
}

/// The state of a card's footer: the one action that fits the item's state.
pub(super) fn card_state(item: &MarketplaceItem) -> ExtensionState {
    match &item.state {
        ItemState::NotInstalled => ExtensionState::Catalog,
        ItemState::Installed { enabled, update } => ExtensionState::Installed {
            enabled: *enabled,
            update: update.clone().map(SharedString::from),
        },
        ItemState::Installing { percent } => ExtensionState::Installing { percent: *percent },
        ItemState::Failed { reason } => ExtensionState::Failed {
            reason: SharedString::from(reason.clone()),
        },
        ItemState::Incompatible { requires } => ExtensionState::Incompatible {
            requires: SharedString::from(requires.clone()),
        },
    }
}

/// The mark an agent's card draws: the one the sidebar and model picker draw for its kind. None when the desktop
/// has no mark for the kind, and for an item that is not an agent.
fn agent_mark(agent_kind: Option<&str>) -> Option<AgentKind> {
    let mark = rail::agent_kind(agent_of_kind(agent_kind?));
    (mark != AgentKind::Unknown).then_some(mark)
}

/// The mark to draw for an item wherever it appears: its agent's own mark, if it has one.
pub(super) fn item_mark(item: &MarketplaceItem) -> Option<AgentKind> {
    agent_mark(item.agent_kind.as_deref())
}

/// The icon an item draws in a card, a plate, a row or a chip: exactly one of these four.
pub(super) enum ItemIcon {
    /// The logo the listing sends, once the service has answered for it.
    Logo(ImageSource),
    /// The agent's own mark, drawn in its own colours and never tinted.
    Agent(AgentKind),
    /// The Lucide icon of the item's kind.
    Kind(IconName),
    /// No icon: a provider service whose logo is not listed yet (A111). The generic server icon is never drawn for it.
    Unmarked,
}

/// The one resolver of an item's icon: its listed logo, else its agent's own mark, else the icon of its kind, else none.
/// `kind` is None only for a provider service (A111). The caller looks the logo up, because only the caller holds the
/// service that sends it.
pub(super) fn identity_mark(
    logo: Option<ImageSource>,
    mark: Option<AgentKind>,
    kind: Option<ItemKind>,
) -> ItemIcon {
    match (logo, mark, kind) {
        (Some(logo), _, _) => ItemIcon::Logo(logo),
        (None, Some(mark), _) => ItemIcon::Agent(mark),
        (None, None, Some(kind)) => ItemIcon::Kind(kind_icon(kind)),
        (None, None, None) => ItemIcon::Unmarked,
    }
}

/// The services whose own logo the Marketplace draws from their provider package (A111).
const PROVIDER_SERVICES: &[&str] = &["github", "gitlab", "linear", "jira"];

/// The kind a service row falls back to: the server icon for a custom or self-hosted service, and none for a provider,
/// whose mark is never the generic server icon (A111).
pub(super) fn service_kind(service_id: &str) -> Option<ItemKind> {
    (!PROVIDER_SERVICES.contains(&service_id)).then_some(ItemKind::Service)
}

/// The listing whose package id is `package_id`: the one a service or an installed skill joins to.
pub(super) fn listing_for<'a>(
    items: &'a [MarketplaceItem],
    package_id: &str,
) -> Option<&'a MarketplaceItem> {
    items.iter().find(|item| {
        item.extension
            .as_deref()
            .is_some_and(|entry| entry.id.as_str() == package_id)
    })
}

/// The side of a mark drawn in a list row, in pixels: provider and bundled marks are 16 px (A111).
const ROW_MARK_PX: f32 = 16.0;

/// The leading mark of a list row for an item's icon; none when the item draws no icon.
pub(super) fn row_leading(icon: ItemIcon) -> Option<RowLeading> {
    match icon {
        ItemIcon::Logo(logo) => Some(RowLeading::Element(
            div()
                .debug_selector(|| "marketplace-row-logo".to_owned())
                .child(img(logo).size(px(ROW_MARK_PX)))
                .into_any_element(),
        )),
        ItemIcon::Agent(mark) => Some(RowLeading::Agent(mark, AgentIconSize::Small)),
        ItemIcon::Kind(icon) => Some(RowLeading::Icon(icon)),
        ItemIcon::Unmarked => None,
    }
}

/// One item as a card. Its Switch changes the sample; every other press opens the item's page,
/// where its actions live (Review and install is not available yet).
fn card(frame: &MarketplaceFrame, item: &MarketplaceItem, cx: &mut App) -> ExtensionCard {
    let id = item.id;
    let shell = frame.shell.clone();
    let mut card = ExtensionCard::new(
        SharedString::from(format!("marketplace-card-{}", item.id.0)),
        item.name.clone(),
        card_state(item),
    )
    .publisher(item.publisher.clone())
    .source("Marketplace")
    .version(item.version.clone())
    .description(item.description.clone())
    .settings(item.has_settings);
    card = match identity_mark(
        item_images::logo(frame, item, cx),
        item_mark(item),
        Some(item.kind),
    ) {
        ItemIcon::Logo(logo) => card.logo(logo),
        ItemIcon::Agent(mark) => card.agent(mark),
        ItemIcon::Kind(icon) => card.icon(icon),
        ItemIcon::Unmarked => card,
    };
    for add in &item.adds {
        card = card.add(IconName::Plus, add.clone());
    }
    card.on_action(move |action, window, cx| {
        let _ = shell.update(cx, |shell, cx| match action {
            ExtensionAction::Toggle(enabled) => shell.set_marketplace_enabled(id, enabled, cx),
            ExtensionAction::Update => shell.run_card_update(id, cx),
            ExtensionAction::More => shell.open_item_menu(id, window, cx),
            _ => shell.open_marketplace(MarketplacePage::Item(id), cx),
        });
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{Image, ImageFormat};

    use super::*;

    /// A one-pixel SVG as a listed logo.
    fn logo() -> ImageSource {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\"/>".to_vec(),
        ))
        .into()
    }

    #[test]
    fn an_agent_with_a_desktop_mark_draws_that_mark() {
        assert_eq!(
            agent_mark(Some("gentle-shell")),
            Some(AgentKind::GentleShell)
        );
        assert_eq!(agent_mark(Some("claude")), Some(AgentKind::Claude));
        assert_eq!(agent_mark(Some("gemini")), Some(AgentKind::Gemini));
        assert_eq!(agent_mark(Some("opencode")), Some(AgentKind::OpenCode));
        assert_eq!(agent_mark(Some("cursor")), Some(AgentKind::Cursor));
    }

    #[test]
    fn a_kind_without_a_mark_and_a_non_agent_have_none() {
        assert_eq!(agent_mark(Some("my-own-kind")), None);
        assert_eq!(agent_mark(None), None);
    }

    #[test]
    fn a_plain_tool_with_a_logo_draws_the_logo() {
        assert!(matches!(
            identity_mark(Some(logo()), None, Some(ItemKind::Tool)),
            ItemIcon::Logo(_)
        ));
    }

    #[test]
    fn an_agent_with_a_logo_draws_the_logo_before_its_mark() {
        assert!(matches!(
            identity_mark(Some(logo()), Some(AgentKind::Claude), Some(ItemKind::Agent)),
            ItemIcon::Logo(_)
        ));
    }

    #[test]
    fn an_agent_without_a_logo_draws_its_own_mark() {
        assert!(matches!(
            identity_mark(None, Some(AgentKind::Claude), Some(ItemKind::Agent)),
            ItemIcon::Agent(AgentKind::Claude)
        ));
    }

    #[test]
    fn a_plain_tool_without_a_logo_draws_the_icon_of_its_kind() {
        assert!(matches!(
            identity_mark(None, None, Some(ItemKind::Tool)),
            ItemIcon::Kind(IconName::Terminal)
        ));
    }

    #[test]
    fn an_app_with_nothing_listed_draws_the_icon_of_its_kind() {
        assert!(matches!(
            identity_mark(None, None, Some(ItemKind::Service)),
            ItemIcon::Kind(IconName::Server)
        ));
    }

    #[test]
    fn a_provider_service_without_a_listed_logo_draws_no_icon() {
        for provider in ["github", "gitlab", "linear", "jira"] {
            assert!(
                matches!(
                    identity_mark(None, None, service_kind(provider)),
                    ItemIcon::Unmarked
                ),
                "{provider} must not fall back to the generic server icon"
            );
        }
    }

    #[test]
    fn a_provider_service_with_a_listed_logo_draws_the_logo() {
        assert!(matches!(
            identity_mark(Some(logo()), None, service_kind("github")),
            ItemIcon::Logo(_)
        ));
    }

    #[test]
    fn a_custom_service_without_a_logo_draws_the_server_icon() {
        assert!(matches!(
            identity_mark(None, None, service_kind("acme-cloud")),
            ItemIcon::Kind(IconName::Server)
        ));
    }

    #[test]
    fn a_bundled_skill_without_an_icon_draws_the_skill_icon() {
        assert!(matches!(
            identity_mark(None, None, Some(ItemKind::Skill)),
            ItemIcon::Kind(IconName::WandSparkles)
        ));
    }
}
