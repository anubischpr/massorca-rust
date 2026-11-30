//! A package's listed images: a card's logo and an item page's banner, fetched through `extensions.asset`.

use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui::{App, Global, Image, ImageFormat, ImageSource, WeakEntity};
use massorca_protocol::methods::extensions::ExtensionAssetParams;

use super::MarketplaceFrame;
use crate::model::marketplace::{HostTarget, ImageKey, ImageSlots, MarketplaceItem};
use crate::service::ServiceHandle;
use crate::shell::Shell;

/// Every listed image asked for so far, by key; a global, so page draws read it directly.
#[derive(Default)]
struct ItemImages(ImageSlots<Arc<Image>>);

impl Global for ItemImages {}

/// The longest side a listed image may have; a larger one is refused before its pixels are decoded.
const MAX_IMAGE_SIDE: u32 = 4096;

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

/// The loaded image of a key; the first ask for it starts its fetch, when a service is connected.
fn listed(frame: &MarketplaceFrame, key: ImageKey, cx: &mut App) -> Option<ImageSource> {
    let images = &mut cx.default_global::<ItemImages>().0;
    if let Some(image) = images.loaded(&key) {
        return Some(image.into());
    }
    let service = frame.service.clone()?;
    if images.begin(&key) {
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
        cx.update_global::<ItemImages, _>(|images, _| images.0.finish(&key, image));
        let _ = shell.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

/// The image a listed asset holds, when its bytes decode as that image (an SVG is checked as text).
fn decode(data: &str) -> Option<Arc<Image>> {
    let bytes = STANDARD.decode(data).ok()?;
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

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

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
        Arc::new(Image::from_bytes(ImageFormat::Svg, text.as_bytes().to_vec()))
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
        assert!(!Arc::ptr_eq(&in_dark, &in_light), "light draws its own image");
        assert!(!text_of(&in_light).contains(dark.as_str()));
    }

    #[test]
    fn a_full_colour_mark_keeps_its_bytes() {
        let dark = ink_of(&Theme::new(Appearance::Dark));
        let mut cache = BTreeMap::new();
        let mark = svg(FULL_COLOUR);
        let drawn = inked(&mut cache, &key(), mark.clone(), &dark);
        assert!(Arc::ptr_eq(&drawn, &mark), "a full-colour mark is drawn as listed");
        assert_eq!(drawn.bytes, FULL_COLOUR.as_bytes());
    }
}
