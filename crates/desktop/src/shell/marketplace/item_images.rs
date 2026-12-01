//! A package's listed images: a card's logo and an item page's banner, fetched through `extensions.asset`.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui::{App, Global, Image, ImageFormat, ImageSource, WeakEntity};
use massorca_protocol::methods::extensions::ExtensionAssetParams;
use massorca_ui::{ActiveTheme, Theme};

use super::MarketplaceFrame;
use crate::model::marketplace::{HostTarget, ImageKey, ImageSlots, MarketplaceItem};
use crate::service::ServiceHandle;
use crate::shell::Shell;

/// The listed images asked for so far, by key, and single-ink marks drawn in each ink; a global, so draws read it.
#[derive(Default)]
struct ItemImages {
    slots: ImageSlots<Arc<Image>>,
    inked: BTreeMap<(ImageKey, String), Arc<Image>>,
}

impl Global for ItemImages {}

/// The longest side a listed image may have; a larger one is refused before its pixels are decoded.
const MAX_IMAGE_SIDE: u32 = 4096;

/// The paint a single-ink mark uses for the ink it is drawn in.
const CURRENT_COLOUR: &str = "currentColor";

/// The logo a card draws, once it has loaded.
pub(super) fn logo(
    frame: &MarketplaceFrame,
    item: &MarketplaceItem,
    cx: &mut App,
) -> Option<ImageSource> {
    listed(frame, item.logo_key()?, cx)
}

/// The banner image an item page draws above its header, once it has loaded.
pub(super) fn banner(
    frame: &MarketplaceFrame,
    item: &MarketplaceItem,
    cx: &mut App,
) -> Option<ImageSource> {
    listed(frame, item.banner_key()?, cx)
}

/// The icon a bundled skill ships as SVG markup in one ink, decoded through the same decoder as listed images and drawn in
/// the theme's text colour. No service call is made for it: each version decodes once.
pub(super) fn bundled_icon(
    name: &str,
    version: &str,
    markup: &str,
    cx: &mut App,
) -> Option<ImageSource> {
    let key = ImageKey {
        host: HostTarget::Local.id(),
        package: format!("bundled-skill/{name}"),
        version: version.to_owned(),
        path: "icon.svg".to_owned(),
    };
    let ink = ink_of(cx.theme());
    let images = cx.default_global::<ItemImages>();
    if images.slots.begin(&key) {
        images
            .slots
            .finish(&key, decode_bytes(markup.as_bytes().to_vec()));
    }
    images
        .slots
        .loaded(&key)
        .map(|image| inked(&mut images.inked, &key, image, &ink).into())
}

/// The loaded image of a key in the current theme's ink; the first ask starts its fetch, when a service is connected.
fn listed(frame: &MarketplaceFrame, key: ImageKey, cx: &mut App) -> Option<ImageSource> {
    let ink = ink_of(cx.theme());
    let images = cx.default_global::<ItemImages>();
    if let Some(image) = images.slots.loaded(&key) {
        return Some(inked(&mut images.inked, &key, image, &ink).into());
    }
    let service = frame.service.clone()?;
    if images.slots.begin(&key) {
        fetch(service, key, frame.shell.clone(), cx);
    }
    None
}

/// Asks the service for one listed image, decodes it off the UI thread and records the answer.
fn fetch(service: ServiceHandle, key: ImageKey, shell: WeakEntity<Shell>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let params = ExtensionAssetParams {
            id: key.package.clone(),
            path: key.path.clone(),
        };
        let answer = match HostTarget::from_key(&key.host.0) {
            Some(HostTarget::Paired(host)) => service.host_extension_asset(host, params).await,
            _ => service.extension_asset(params).await,
        };
        let image = match answer {
            Ok(asset) => {
                let data = asset.data;
                cx.background_executor()
                    .spawn(async move { decode(&data) })
                    .await
            }
            Err(_) => None,
        };
        cx.update_global::<ItemImages, _>(|images, _| images.slots.finish(&key, image));
        let _ = shell.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

/// The image a listed asset holds, when its bytes decode as that image.
fn decode(data: &str) -> Option<Arc<Image>> {
    decode_bytes(STANDARD.decode(data).ok()?)
}

/// The image `bytes` hold, when they decode as that image (an SVG is checked as text): the one decoder of listed and
/// bundled images.
fn decode_bytes(bytes: Vec<u8>) -> Option<Arc<Image>> {
    let Ok(format) = image::guess_format(&bytes) else {
        let svg = std::str::from_utf8(&bytes).is_ok_and(|text| text.contains("<svg"));
        return svg.then(|| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes)));
    };
    let listed = match format {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::WebP => ImageFormat::Webp,
        image::ImageFormat::Gif => ImageFormat::Gif,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        image::ImageFormat::Tiff => ImageFormat::Tiff,
        _ => return None,
    };
    let (width, height) = image::ImageReader::with_format(Cursor::new(&bytes), format)
        .into_dimensions()
        .ok()?;
    if width.max(height) > MAX_IMAGE_SIDE {
        return None;
    }
    image::load_from_memory_with_format(&bytes, format).ok()?;
    Some(Arc::new(Image::from_bytes(listed, bytes)))
}

/// The ink a single-ink mark is drawn in: the theme's primary text colour, as `#rrggbb`.
fn ink_of(theme: &Theme) -> String {
    let ink = theme.palette.text.primary;
    let channel = |value: f32| (value * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(ink.r),
        channel(ink.g),
        channel(ink.b)
    )
}

/// The image a listed asset draws in `ink`: an SVG that paints `currentColor` takes the ink; others are kept as listed.
fn inked(
    cache: &mut BTreeMap<(ImageKey, String), Arc<Image>>,
    key: &ImageKey,
    image: Arc<Image>,
    ink: &str,
) -> Arc<Image> {
    let text = match image.format {
        ImageFormat::Svg => std::str::from_utf8(&image.bytes).ok(),
        _ => None,
    };
    let Some(text) = text.filter(|text| text.contains(CURRENT_COLOUR)) else {
        return image;
    };
    cache
        .entry((key.clone(), ink.to_owned()))
        .or_insert_with(|| {
            let recoloured = text.replace(CURRENT_COLOUR, ink);
            Arc::new(Image::from_bytes(ImageFormat::Svg, recoloured.into_bytes()))
        })
        .clone()
}

#[cfg(test)]
mod tests {
    use massorca_ui::Appearance;

    use super::*;

    /// A single-ink mark, as the GitHub CLI and the massorca skill marks are: its paint is `currentColor`.
    const SINGLE_INK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="currentColor" d="M8 0a8 8 0 1 0 0 16A8 8 0 0 0 8 0z"/></svg>"##;
    /// A full-colour mark: its paint is fixed, so it is drawn as listed.
    const FULL_COLOUR: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path fill="#f05133" d="M8 0a8 8 0 1 0 0 16A8 8 0 0 0 8 0z"/></svg>"##;

    fn key() -> ImageKey {
        ImageKey {
            host: HostTarget::Local.id(),
            package: "acme.notes".to_owned(),
            version: "1.0.0".to_owned(),
            path: "logo.svg".to_owned(),
        }
    }

    fn svg(text: &str) -> Arc<Image> {
        Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            text.as_bytes().to_vec(),
        ))
    }

    fn text_of(image: &Image) -> &str {
        std::str::from_utf8(&image.bytes).expect("an SVG is text")
    }

    #[test]
    fn a_single_ink_mark_takes_the_text_colour_of_each_theme() {
        let dark = ink_of(&Theme::new(Appearance::Dark));
        let light = ink_of(&Theme::new(Appearance::Light));
        assert_eq!(dark, "#ececef", "the dark theme's text.primary");
        assert_eq!(light, "#17171c", "the light theme's text.primary");
        let mut cache = BTreeMap::new();
        let in_dark = inked(&mut cache, &key(), svg(SINGLE_INK), &dark);
        let in_light = inked(&mut cache, &key(), svg(SINGLE_INK), &light);
        assert!(text_of(&in_dark).contains(dark.as_str()));
        assert!(text_of(&in_light).contains(light.as_str()));
        assert!(!text_of(&in_light).contains("currentColor"));
    }

    #[test]
    fn a_theme_switch_does_not_serve_the_dark_image() {
        let dark = ink_of(&Theme::new(Appearance::Dark));
        let light = ink_of(&Theme::new(Appearance::Light));
        let mut cache = BTreeMap::new();
        let mark = svg(SINGLE_INK);
        let in_dark = inked(&mut cache, &key(), mark.clone(), &dark);
        let in_light = inked(&mut cache, &key(), mark, &light);
        assert!(
            !Arc::ptr_eq(&in_dark, &in_light),
            "light draws its own image"
        );
        assert!(!text_of(&in_light).contains(dark.as_str()));
    }

    #[test]
    fn a_full_colour_mark_keeps_its_bytes() {
        let dark = ink_of(&Theme::new(Appearance::Dark));
        let mut cache = BTreeMap::new();
        let mark = svg(FULL_COLOUR);
        let drawn = inked(&mut cache, &key(), mark.clone(), &dark);
        assert!(
            Arc::ptr_eq(&drawn, &mark),
            "a full-colour mark is drawn as listed"
        );
        assert_eq!(drawn.bytes, FULL_COLOUR.as_bytes());
    }
}
