//! Pure browser-tab navigation state, URL resolution, popup filtering, and per-profile
//! storage identifier helpers for Work panel browser tabs.

use base64::Engine as _;
use image::ImageFormat;
use image::imageops::FilterType;
use massorca_ui::components::browser_chrome::{AddressIntent, SiteSecurity};
use massorca_ui::components::composer::ElementPreview;

/// Maximum pixel dimensions of a stored element visual preview thumbnail.
pub const MAX_ELEMENT_PREVIEW_WIDTH: u32 = 280;
pub const MAX_ELEMENT_PREVIEW_HEIGHT: u32 = 140;
/// Maximum encoded PNG payload size accepted from the WebView (256 KiB).
const MAX_ELEMENT_PREVIEW_BYTES: usize = 256 * 1024;

/// Plain state of one browser tab in the Work panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserTabModel {
    pub id: String,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    pub zoom_percent: u32,
    pub error: Option<String>,
    pub find_open: bool,
    pub find_query: String,
    pub find_match_current: usize,
    pub find_match_total: usize,
    pub picker_active: bool,
    history: Vec<String>,
    history_index: Option<usize>,
}

/// Messages sent from the embedded `wry` WebView's injected bridge script via `window.ipc.postMessage`.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserIpcMessage {
    /// The user selected a DOM element and submitted its floating comment card.
    ElementAnnotated {
        tag: String,
        selector: String,
        #[serde(default)]
        element_id: Option<String>,
        #[serde(default)]
        classes: Vec<String>,
        #[serde(default)]
        display_name: String,
        #[serde(default)]
        text_snippet: String,
        #[serde(default)]
        x: i32,
        #[serde(default)]
        y: i32,
        #[serde(default)]
        width: i32,
        #[serde(default)]
        height: i32,
        #[serde(default)]
        page_url: String,
        #[serde(default)]
        page_title: String,
        #[serde(default)]
        comment: String,
        #[serde(default)]
        preview_data_url: Option<String>,
        #[serde(default)]
        preview_width: u32,
        #[serde(default)]
        preview_height: u32,
    },
    /// The user cancelled element-inspection mode (e.g. via Escape or card Cancel).
    PickerCancelled,
    /// Updated match position and count reported by in-page search.
    FindResult { current: usize, total: usize },
    /// SPA/history URL update (`pushState`, `replaceState`, `popstate`, `hashchange`).
    UrlChanged {
        url: String,
        #[serde(default)]
        title: String,
    },
    /// Reply from an agent-initiated `browser.eval` or `browser.inspect` script executed inside the page.
    HostCommandResult {
        request_id: String,
        ok: bool,
        #[serde(default)]
        result: Option<serde_json::Value>,
        #[serde(default)]
        error: Option<String>,
    },
    /// Requests a native host-window screenshot crop when client-side WebView capture fails.
    PreviewRequest {
        request_id: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
}

/// Decodes and validates a `data:image/png;base64,...` element preview captured by the WebView,
/// downscaling it within [`MAX_ELEMENT_PREVIEW_WIDTH`]×[`MAX_ELEMENT_PREVIEW_HEIGHT`] if needed.
pub fn decode_element_preview_data_url(data_url: &str) -> Option<ElementPreview> {
    let trimmed = data_url.trim();
    let encoded = trimmed.strip_prefix("data:image/png;base64,")?;
    if encoded.is_empty() || encoded.len() > MAX_ELEMENT_PREVIEW_BYTES * 2 {
        return None;
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .ok()?;
    if raw.is_empty() || raw.len() > MAX_ELEMENT_PREVIEW_BYTES {
        return None;
    }
    let decoded = image::load_from_memory_with_format(&raw, ImageFormat::Png).ok()?;
    let (w, h) = (decoded.width(), decoded.height());
    if w == 0 || h == 0 {
        return None;
    }
    if w <= MAX_ELEMENT_PREVIEW_WIDTH && h <= MAX_ELEMENT_PREVIEW_HEIGHT {
        return ElementPreview::from_png(raw, w, h);
    }
    let resized = decoded.resize(
        MAX_ELEMENT_PREVIEW_WIDTH,
        MAX_ELEMENT_PREVIEW_HEIGHT,
        FilterType::Triangle,
    );
    let mut out = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut out);
    resized.write_to(&mut cursor, ImageFormat::Png).ok()?;
    if out.len() > MAX_ELEMENT_PREVIEW_BYTES {
        return None;
    }
    ElementPreview::from_png(out, resized.width(), resized.height())
}

/// Encodes a validated [`ElementPreview`] into a `data:image/png;base64,...` URI for WebView delivery.
pub fn encode_element_preview_data_url(preview: &ElementPreview) -> String {
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(preview.bytes())
    )
}

/// Parses a raw JSON IPC payload from `window.ipc.postMessage`, ignoring unknown or malformed frames.
pub fn parse_browser_ipc_message(raw: &str) -> Option<BrowserIpcMessage> {
    serde_json::from_str::<BrowserIpcMessage>(raw.trim()).ok()
}

/// Actions offered inside the browser toolbar's overflow (`...`) menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserMoreAction {
    FindInPage,
    ToggleElementPicker,
    OpenExternal,
    CopyUrl,
    ReloadIgnoringCache,
    ClearAnnotations,
}

impl BrowserTabModel {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: "New browser tab".to_owned(),
            url: String::new(),
            loading: false,
            can_back: false,
            can_forward: false,
            zoom_percent: 100,
            error: None,
            find_open: false,
            find_query: String::new(),
            find_match_current: 0,
            find_match_total: 0,
            picker_active: false,
            history: Vec::new(),
            history_index: None,
        }
    }

    /// Starts navigating to `url`, truncating any forward history entries beyond the active entry.
    pub fn navigate(&mut self, url: impl Into<String>) {
        let url = url.into();
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
            return;
        }
        let target = trimmed.to_owned();
        self.push_history(&target);
        self.url = target.clone();
        self.title = target;
        self.loading = true;
        self.error = None;
        self.picker_active = false;
        self.find_match_current = 0;
        self.find_match_total = 0;
        self.sync_history_flags();
    }

    /// Records a URL reported by the WebView engine (link click, redirect, or history step).
    pub fn record_engine_navigation(&mut self, url: &str) {
        let trimmed = url.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
            return;
        }
        let prev_url = self.url.clone();
        if let Some(idx) = self.history_index {
            if idx > 0 && self.history[idx - 1] == trimmed {
                self.history_index = Some(idx - 1);
            } else if idx + 1 < self.history.len() && self.history[idx + 1] == trimmed {
                self.history_index = Some(idx + 1);
            } else if self.history[idx] != trimmed {
                self.push_history(trimmed);
            }
        } else {
            self.push_history(trimmed);
        }
        self.url = trimmed.to_owned();
        if self.title == "New browser tab" || self.title.is_empty() || self.title == prev_url {
            self.title = trimmed.to_owned();
        }
        self.sync_history_flags();
    }

    /// Steps back in the tab's recorded history, returning the target URL when available.
    pub fn go_back(&mut self) -> Option<String> {
        let idx = self.history_index?;
        if idx == 0 {
            return None;
        }
        let next = idx - 1;
        self.history_index = Some(next);
        let target = self.history[next].clone();
        let prev_url = std::mem::replace(&mut self.url, target.clone());
        if self.title == prev_url || self.title.is_empty() {
            self.title = target.clone();
        }
        self.error = None;
        self.picker_active = false;
        self.sync_history_flags();
        Some(target)
    }

    /// Steps forward in the tab's recorded history, returning the target URL when available.
    pub fn go_forward(&mut self) -> Option<String> {
        let idx = self.history_index?;
        if idx + 1 >= self.history.len() {
            return None;
        }
        let next = idx + 1;
        self.history_index = Some(next);
        let target = self.history[next].clone();
        let prev_url = std::mem::replace(&mut self.url, target.clone());
        if self.title == prev_url || self.title.is_empty() {
            self.title = target.clone();
        }
        self.error = None;
        self.picker_active = false;
        self.sync_history_flags();
        Some(target)
    }

    /// Applies authoritative back/forward availability reported by the native WebView.
    pub fn apply_engine_history_flags(&mut self, can_back: bool, can_forward: bool) {
        self.can_back = can_back;
        self.can_forward = can_forward;
    }

    fn push_history(&mut self, url: &str) {
        if let Some(idx) = self.history_index {
            self.history.truncate(idx + 1);
            if self.history.last().map(String::as_str) == Some(url) {
                return;
            }
        }
        self.history.push(url.to_owned());
        self.history_index = Some(self.history.len() - 1);
    }

    fn sync_history_flags(&mut self) {
        self.can_back = self.history_index.is_some_and(|idx| idx > 0);
        self.can_forward = self
            .history_index
            .is_some_and(|idx| idx + 1 < self.history.len());
    }
}

/// Maps a URL to the `BrowserChrome` security indicator.
pub fn site_security(url: &str) -> SiteSecurity {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed == "about:blank" {
        return SiteSecurity::Local;
    }
    if trimmed.starts_with("https://") {
        return SiteSecurity::Secure;
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = if authority.starts_with('[') {
            authority
                .split(']')
                .next()
                .map(|s| s.trim_start_matches('['))
                .unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if matches!(host, "localhost" | "127.0.0.1" | "::1") {
            return SiteSecurity::Local;
        }
        return SiteSecurity::NotSecure;
    }
    SiteSecurity::Local
}

/// Turns an address-bar intent into a navigable URL.
pub fn navigation_url(intent: &AddressIntent) -> String {
    match intent {
        AddressIntent::Open(url) => url.clone(),
        AddressIntent::Search(query) => {
            let mut encoded = String::with_capacity(query.len());
            for byte in query.bytes() {
                match byte {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        encoded.push(byte as char);
                    }
                    b' ' => encoded.push('+'),
                    other => {
                        encoded.push('%');
                        encoded.push(hex_upper(other >> 4));
                        encoded.push(hex_upper(other & 0x0f));
                    }
                }
            }
            format!("https://duckduckgo.com/?q={encoded}")
        }
    }
}

fn hex_upper(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

/// Filters `window.open` / external-target URLs before opening a new browser tab in the Work panel.
/// Only `http://` and `https://` destinations open new tabs; `about:blank`, empty, and script schemes are denied.
pub fn popup_target_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Whether a top-level WebView navigation URL may load inside a Work panel browser tab.
pub fn is_allowed_webview_navigation(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "about:blank"
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
}

/// Derives a deterministic 16-byte identifier from `browser_dir` for WebView data-store isolation on macOS.
pub fn profile_data_store_id(browser_dir: &std::path::Path) -> [u8; 16] {
    let bytes = browser_dir.to_string_lossy();
    let lo = fnv1a_64(0xcbf2_9ce4_8422_2325, bytes.as_bytes());
    let hi = fnv1a_64(0xaf63_bd4c_8601_b7df, bytes.as_bytes());
    let mut id = [0_u8; 16];
    id[..8].copy_from_slice(&lo.to_le_bytes());
    id[8..].copy_from_slice(&hi.to_le_bytes());
    id
}

fn fnv1a_64(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_security_distinguishes_local_https_and_plain_http() {
        assert_eq!(site_security(""), SiteSecurity::Local);
        assert_eq!(
            site_security("http://localhost:3000/app"),
            SiteSecurity::Local
        );
        assert_eq!(site_security("http://127.0.0.1:8080"), SiteSecurity::Local);
        assert_eq!(site_security("https://example.com"), SiteSecurity::Secure);
        assert_eq!(
            site_security("http://example.com/login"),
            SiteSecurity::NotSecure
        );
        assert_eq!(
            navigation_url(&AddressIntent::Search("rust wry".into())),
            "https://duckduckgo.com/?q=rust+wry"
        );
    }

    #[test]
    fn browser_tab_history_tracks_back_forward_and_truncates_on_new_navigation() {
        let mut tab = BrowserTabModel::new("b1");
        assert!(!tab.can_back);
        assert!(!tab.can_forward);

        tab.navigate("https://example.com");
        assert_eq!(tab.url, "https://example.com");
        assert!(!tab.can_back);
        assert!(!tab.can_forward);

        tab.navigate("https://example.com/docs");
        assert!(tab.can_back);
        assert!(!tab.can_forward);

        assert_eq!(tab.go_back().as_deref(), Some("https://example.com"));
        assert!(!tab.can_back);
        assert!(tab.can_forward);

        assert_eq!(
            tab.go_forward().as_deref(),
            Some("https://example.com/docs")
        );
        assert!(tab.can_back);
        assert!(!tab.can_forward);

        // Stepping back then navigating to a new page drops the forward entry.
        assert_eq!(tab.go_back().as_deref(), Some("https://example.com"));
        tab.navigate("https://example.com/other");
        assert!(tab.can_back);
        assert!(!tab.can_forward);
        assert_eq!(tab.go_forward(), None);
    }

    #[test]
    fn popup_and_navigation_filters_allow_web_urls_and_reject_unsafe_schemes() {
        assert_eq!(
            popup_target_url(" https://example.com/oauth "),
            Some("https://example.com/oauth".to_owned())
        );
        assert_eq!(
            popup_target_url("http://localhost:3000/callback"),
            Some("http://localhost:3000/callback".to_owned())
        );
        assert_eq!(popup_target_url(""), None);
        assert_eq!(popup_target_url("about:blank"), None);
        assert_eq!(popup_target_url("javascript:alert(1)"), None);

        assert!(is_allowed_webview_navigation("https://example.com"));
        assert!(is_allowed_webview_navigation("about:blank"));
        assert!(is_allowed_webview_navigation("data:text/html,hi"));
        assert!(!is_allowed_webview_navigation("javascript:alert(1)"));
        assert!(!is_allowed_webview_navigation("file:///etc/passwd"));
    }

    #[test]
    fn profile_data_store_id_is_deterministic_and_distinct_per_directory() {
        let a = std::path::Path::new("/tmp/profiles/default/desktop/browser");
        let b = std::path::Path::new("/tmp/profiles/work/desktop/browser");
        assert_eq!(profile_data_store_id(a), profile_data_store_id(a));
        assert_ne!(profile_data_store_id(a), profile_data_store_id(b));
    }

    #[test]
    fn parse_browser_ipc_message_handles_all_supported_variants_and_rejects_noise() {
        let annotated = parse_browser_ipc_message(
            r#"{"type":"element_annotated","tag":"button","selector":"header > button#cta","element_id":"cta","classes":["primary"],"display_name":"Deploy","text_snippet":"Deploy","x":12,"y":34,"width":100,"height":32,"page_url":"http://localhost:3000","page_title":"App","comment":"Make brighter"}"#,
        );
        assert_eq!(
            annotated,
            Some(BrowserIpcMessage::ElementAnnotated {
                tag: "button".to_owned(),
                selector: "header > button#cta".to_owned(),
                element_id: Some("cta".to_owned()),
                classes: vec!["primary".to_owned()],
                display_name: "Deploy".to_owned(),
                text_snippet: "Deploy".to_owned(),
                x: 12,
                y: 34,
                width: 100,
                height: 32,
                page_url: "http://localhost:3000".to_owned(),
                page_title: "App".to_owned(),
                comment: "Make brighter".to_owned(),
                preview_data_url: None,
                preview_width: 0,
                preview_height: 0,
            })
        );
        let cmd_reply = parse_browser_ipc_message(
            r#"{"type":"host_command_result","request_id":"brw-1","ok":true,"result":{"url":"https://www.google.com/","value":"Guugle"}}"#,
        );
        assert_eq!(
            cmd_reply,
            Some(BrowserIpcMessage::HostCommandResult {
                request_id: "brw-1".to_owned(),
                ok: true,
                result: Some(
                    serde_json::json!({"url": "https://www.google.com/", "value": "Guugle"})
                ),
                error: None,
            })
        );
        assert_eq!(
            parse_browser_ipc_message(r#"{"type":"picker_cancelled"}"#),
            Some(BrowserIpcMessage::PickerCancelled)
        );
        assert_eq!(
            parse_browser_ipc_message(r#"{"type":"find_result","current":2,"total":5}"#),
            Some(BrowserIpcMessage::FindResult {
                current: 2,
                total: 5
            })
        );
        assert_eq!(
            parse_browser_ipc_message(
                r#"{"type":"url_changed","url":"https://docs.rs/gpui","title":"gpui"}"#
            ),
            Some(BrowserIpcMessage::UrlChanged {
                url: "https://docs.rs/gpui".to_owned(),
                title: "gpui".to_owned(),
            })
        );
        assert_eq!(
            parse_browser_ipc_message(
                r#"{"type":"preview_request","request_id":"prv-1","x":14.5,"y":28.25,"width":14,"height":19}"#
            ),
            Some(BrowserIpcMessage::PreviewRequest {
                request_id: "prv-1".to_owned(),
                x: 14.5,
                y: 28.25,
                width: 14.0,
                height: 19.0,
            })
        );
        assert_eq!(parse_browser_ipc_message("not json"), None);
        assert_eq!(parse_browser_ipc_message(r#"{"type":"unknown"}"#), None);
    }

    #[test]
    fn decode_element_preview_data_url_decodes_valid_png_and_bounds_large_images() {
        let img = image::RgbaImage::from_pixel(400, 200, image::Rgba([66, 133, 244, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
            .expect("encode png");
        let data_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
        let preview = decode_element_preview_data_url(&data_url).expect("decodes png");
        assert!(preview.width <= MAX_ELEMENT_PREVIEW_WIDTH);
        assert!(preview.height <= MAX_ELEMENT_PREVIEW_HEIGHT);
        assert!(preview.width > 0 && preview.height > 0);

        let roundtrip_url = encode_element_preview_data_url(&preview);
        let roundtrip =
            decode_element_preview_data_url(&roundtrip_url).expect("roundtrips encoded preview");
        assert_eq!(roundtrip, preview);

        assert!(decode_element_preview_data_url("data:text/plain,hello").is_none());
        assert!(decode_element_preview_data_url("data:image/png;base64,not-a-png").is_none());
    }
}
