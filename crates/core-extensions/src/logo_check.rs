//! The static-content guard for bundled listing logos: a PNG starts with its signature, and an SVG is plain XML with no
//! script, no embedded or foreign content, and no reference that leaves the file.

use roxmltree::{Document, Node};

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

/// Elements that run, embed or load something, or can rewrite an attribute at runtime (`set`, `animate`).
const FORBIDDEN_ELEMENTS: [&str; 14] = [
    "script",
    "foreignObject",
    "image",
    "iframe",
    "embed",
    "object",
    "link",
    "audio",
    "video",
    "handler",
    "set",
    "animate",
    "animateMotion",
    "animateTransform",
];

/// Why `bytes` is not a logo this build may ship at `path`, or `None` when it is.
pub(crate) fn logo_problem(path: &str, bytes: &[u8]) -> Option<String> {
    if path.ends_with(".png") {
        return (!bytes.starts_with(PNG_SIGNATURE)).then(|| "is not a PNG file".to_owned());
    }
    if path.ends_with(".svg") {
        return svg_problem(bytes);
    }
    Some("is neither a .png nor a .svg file".to_owned())
}

fn svg_problem(bytes: &[u8]) -> Option<String> {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Some("is not UTF-8 text".to_owned());
    };
    let Ok(document) = Document::parse(text) else {
        return Some("is not well-formed XML".to_owned());
    };
    let root = document.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NAMESPACE) {
        return Some("its root is not an <svg> element".to_owned());
    }
    for node in document.descendants().filter(|node| node.is_element()) {
        let name = node.tag_name().name();
        if FORBIDDEN_ELEMENTS.contains(&name) {
            return Some(format!("contains <{name}>"));
        }
        if name == "style" {
            let css = text_of(node);
            if css.contains("@import") || leaves_the_file(&css) {
                return Some("its <style> loads an external resource".to_owned());
            }
        }
        for attribute in node.attributes() {
            let (attr, value) = (attribute.name(), attribute.value());
            if attr.starts_with("on") {
                return Some(format!("has the event attribute {attr}"));
            }
            if attr == "href" && !is_local_fragment(value) {
                return Some("links out through an href".to_owned());
            }
            if leaves_the_file(value) {
                return Some(format!("loads an external resource in {attr}"));
            }
        }
    }
    None
}

/// The character data directly inside `node`, joined.
fn text_of(node: Node<'_, '_>) -> String {
    node.children()
        .filter(Node::is_text)
        .filter_map(|child| child.text())
        .collect()
}

/// An `href` may only name a fragment of this file: `#id`.
fn is_local_fragment(value: &str) -> bool {
    let value = value.trim();
    value.len() > 1 && value.starts_with('#')
}

/// Whether a `url(` in `css` names something other than a fragment of this file.
fn leaves_the_file(css: &str) -> bool {
    let lower = css.to_ascii_lowercase();
    lower.match_indices("url(").any(|(at, _)| {
        let target = lower[at + "url(".len()..]
            .trim_start()
            .trim_start_matches(['"', '\'']);
        !target.starts_with('#')
    })
}

#[cfg(test)]
mod tests {
    use super::logo_problem;

    const SVG_OPEN: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">"#;

    fn svg(body: &str) -> String {
        format!("{SVG_OPEN}{body}</svg>")
    }

    #[test]
    fn plain_static_svg_markup_is_accepted() {
        let samples = [
            svg(r##"<path d="M0 0h24v24H0z" fill="#D97757"/>"##),
            svg(
                r##"<defs><linearGradient id="g"/></defs><rect fill="url(#g)" style="fill:url(#g)"/>"##,
            ),
            svg(r##"<use href="#g"/><a href="#g"><circle r="2"/></a>"##),
            r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><use xlink:href="#g"/></svg>"##.to_owned(),
        ];
        for sample in samples {
            assert_eq!(
                logo_problem("media/icon.svg", sample.as_bytes()),
                None,
                "{sample}"
            );
        }
    }

    #[test]
    fn an_svg_with_active_or_foreign_content_is_refused() {
        let samples = [
            svg("<script>alert(1)</script>"),
            svg("<foreignObject><div/></foreignObject>"),
            svg(r#"<rect onload="x()"/>"#),
            svg(r#"<rect onClick="x()"/>"#),
            svg(r#"<a href="https://example.com/"><circle r="2"/></a>"#),
            svg(r#"<use xlink:href="http://example.com/icon.svg#a"/>"#),
            svg(r#"<a href="data:image/svg+xml,&lt;svg/&gt;"><circle r="2"/></a>"#),
            svg(r#"<use href="icon.svg#a"/>"#),
            svg(r##"<use href="#"/>"##),
            svg(r##"<image href="#a"/>"##),
            svg(r#"<iframe src="https://example.com/"/>"#),
            svg(r#"<set attributeName="href" to="https://example.com/"/>"#),
            svg(r#"<style>@import url(https://example.com/a.css);</style>"#),
            svg(r#"<style>.a{fill:url(https://example.com/a.svg#b)}</style>"#),
            svg(r#"<rect style="fill:url( 'https://example.com/x' )"/>"#),
            svg(r#"<rect fill="url(file:///etc/x)"/>"#),
        ];
        for sample in samples {
            assert!(
                logo_problem("media/icon.svg", sample.as_bytes()).is_some(),
                "accepted: {sample}"
            );
        }
    }

    #[test]
    fn an_svg_that_is_not_an_svg_document_is_refused() {
        let samples: [&[u8]; 5] = [
            b"",
            b"<svg",
            b"not xml at all",
            b"<html xmlns=\"http://www.w3.org/2000/svg\"/>",
            br#"<svg viewBox="0 0 24 24"><path/></svg>"#,
        ];
        for sample in samples {
            assert!(
                logo_problem("media/icon.svg", sample).is_some(),
                "accepted: {sample:?}"
            );
        }
    }

    #[test]
    fn a_png_is_checked_for_its_signature() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(b"IHDR-rest-of-file");
        assert_eq!(logo_problem("media/icon.png", &png), None);
        assert!(logo_problem("media/icon.png", svg("").as_bytes()).is_some());
        assert!(logo_problem("media/icon.png", b"\x89PNG\r\n").is_some());
        assert!(logo_problem("media/icon.png", b"").is_some());
    }

    #[test]
    fn a_logo_must_be_a_png_or_an_svg() {
        assert!(logo_problem("media/icon.gif", b"GIF89a").is_some());
        assert!(logo_problem("media/icon", svg("").as_bytes()).is_some());
    }
}
