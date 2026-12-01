//! The icon an item draws wherever it appears: its listed logo, else its agent's own mark, else the icon of its kind.

use gpui::{App, ImageSource};
use massorca_ui::IconName;
use massorca_ui::components::agent_icon::AgentKind;

use super::MarketplaceFrame;
use super::catalogue::{item_mark, kind_icon};
use super::item_images;
use crate::model::marketplace::{AppRow, ItemKind, MarketplaceItem};

/// The one icon an item draws in a card, a plate, a row or a chip.
pub(super) enum ItemIcon {
    /// The logo the listing sends, once the service has answered for it.
    Logo(ImageSource),
    /// The agent's own mark, drawn in its own colours and never tinted.
    Agent(AgentKind),
    /// The Lucide icon of the item's kind.
    Kind(IconName),
}

/// The icon a catalogue or installed item draws.
pub(super) fn of_item(frame: &MarketplaceFrame, item: &MarketplaceItem, cx: &mut App) -> ItemIcon {
    let logo = item_images::logo(frame, item, cx);
    choose(logo, item_mark(item), item.kind)
}

/// The icon an installed skill or service draws in Your apps: the logo or agent mark of the listing it joins, else
/// the icon of its kind.
pub(super) fn of_app(frame: &MarketplaceFrame, app: &AppRow, cx: &mut App) -> ItemIcon {
    let listing = listing_of_app(&frame.snapshot.items, app);
    let logo = listing.and_then(|item| item_images::logo(frame, item, cx));
    choose(logo, listing.and_then(item_mark), app.kind)
}

/// The listing an app joins to: the one whose package id is the app's id, without its `skill:` or `service:` prefix.
pub(super) fn listing_of_app<'a>(
    items: &'a [MarketplaceItem],
    app: &AppRow,
) -> Option<&'a MarketplaceItem> {
    let id = app
        .key
        .split_once(':')
        .map_or(app.key.as_str(), |(_, id)| id);
    items.iter().find(|item| {
        item.extension
            .as_deref()
            .is_some_and(|entry| entry.id.as_str() == id)
    })
}

/// The one choice an item's icon makes: its logo when it has one, else its agent's mark, else the icon of its kind.
fn choose(logo: Option<ImageSource>, mark: Option<AgentKind>, kind: ItemKind) -> ItemIcon {
    match (logo, mark) {
        (Some(logo), _) => ItemIcon::Logo(logo),
        (None, Some(mark)) => ItemIcon::Agent(mark),
        (None, None) => ItemIcon::Kind(kind_icon(kind)),
    }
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
    fn a_plain_tool_with_a_logo_draws_the_logo() {
        assert!(matches!(
            choose(Some(logo()), None, ItemKind::Tool),
            ItemIcon::Logo(_)
        ));
    }

    #[test]
    fn an_agent_with_a_logo_draws_the_logo_before_its_mark() {
        assert!(matches!(
            choose(Some(logo()), Some(AgentKind::Claude), ItemKind::Agent),
            ItemIcon::Logo(_)
        ));
    }

    #[test]
    fn an_agent_without_a_logo_draws_its_own_mark() {
        assert!(matches!(
            choose(None, Some(AgentKind::Claude), ItemKind::Agent),
            ItemIcon::Agent(AgentKind::Claude)
        ));
    }

    #[test]
    fn a_plain_tool_without_a_logo_draws_the_icon_of_its_kind() {
        assert!(matches!(
            choose(None, None, ItemKind::Tool),
            ItemIcon::Kind(IconName::Terminal)
        ));
    }

    #[test]
    fn an_app_with_nothing_listed_draws_the_icon_of_its_kind() {
        assert!(matches!(
            choose(None, None, ItemKind::Service),
            ItemIcon::Kind(IconName::Server)
        ));
    }
}
