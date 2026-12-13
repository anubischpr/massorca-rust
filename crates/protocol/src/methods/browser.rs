//! Live embedded browser control (`browser.*`, capability `browser/1`).
//!
//! Connects coding agents and the CLI through the service to MassOrca Desktop's live embedded
//! `wry` WebView tabs so agents can list tabs, inspect DOM elements, navigate, and evaluate
//! JavaScript directly on open pages.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Lists open embedded browser tabs reported by connected MassOrca Desktop hosts.
pub const TABS: &str = "browser.tabs";
/// Navigates an embedded browser tab to a new URL.
pub const NAVIGATE: &str = "browser.navigate";
/// Evaluates JavaScript in a live embedded browser tab and returns the serialized JSON result.
pub const EVAL: &str = "browser.eval";
/// Inspects the current page or matching DOM elements in an embedded browser tab.
pub const INSPECT: &str = "browser.inspect";

/// Publishes the desktop host's currently open embedded browser tabs to the service.
pub const HOST_REGISTER: &str = "browser.host.register";
/// Opens the command stream through which the service pushes live browser commands to Desktop.
pub const HOST_SUBSCRIBE: &str = "browser.host.subscribe";
/// Resolves a pending browser command previously pushed over `browser.host.subscribe`.
pub const HOST_REPLY: &str = "browser.host.reply";

/// Maximum JavaScript source length accepted by `browser.eval` (64 KiB).
pub const MAX_SCRIPT_BYTES: usize = 64 * 1024;
/// Maximum serialized result payload returned by `browser.eval` or `browser.inspect` (256 KiB).
pub const MAX_RESULT_BYTES: usize = 256 * 1024;
/// Maximum CSS selector length accepted by `browser.inspect` (2 KiB).
pub const MAX_SELECTOR_BYTES: usize = 2 * 1024;
/// Maximum URL length accepted by `browser.navigate` (8 KiB).
pub const MAX_URL_BYTES: usize = 8 * 1024;

/// Metadata for one open embedded browser tab inside MassOrca Desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabInfo {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

/// Params of `browser.tabs`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
}

/// Result of `browser.tabs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTabsResult {
    pub host_connected: bool,
    #[serde(default)]
    pub tabs: Vec<BrowserTabInfo>,
}

/// Params of `browser.navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserNavigateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub url: String,
}

/// Result of `browser.navigate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserNavigateResult {
    pub tab_id: String,
    pub url: String,
    pub title: String,
}

/// Params of `browser.eval`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserEvalParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    pub script: String,
}

/// Result of `browser.eval`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserEvalResult {
    pub tab_id: String,
    pub url: String,
    pub value: Value,
}

/// Params of `browser.inspect`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserInspectParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
}

/// Compact DOM snapshot of one element returned by `browser.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserElementSnapshot {
    pub tag: String,
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default)]
    pub classes: Vec<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub outer_html: String,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Result of `browser.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserInspectResult {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default)]
    pub match_count: usize,
    #[serde(default)]
    pub elements: Vec<BrowserElementSnapshot>,
}

/// Params of `browser.host.register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHostRegisterParams {
    pub host_id: String,
    #[serde(default)]
    pub tabs: Vec<BrowserTabInfo>,
}

/// Result of `browser.host.register`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHostRegisterResult {
    pub tab_count: usize,
}

/// Params of `browser.host.subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHostSubscribeParams {
    pub host_id: String,
}

/// Command kind pushed from the service to MassOrca Desktop over `browser.host.subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserHostCommandKind {
    Navigate {
        url: String,
    },
    Eval {
        script: String,
    },
    Inspect {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selector: Option<String>,
    },
}

/// One live command dispatched to a MassOrca Desktop embedded browser tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHostCommand {
    pub request_id: String,
    pub tab_id: String,
    #[serde(flatten)]
    pub command: BrowserHostCommandKind,
}

/// Params of `browser.host.reply`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserHostReplyParams {
    pub request_id: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of `browser.host.reply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHostReplyResult {
    pub accepted: bool,
}

/// Returns whether `url` uses a scheme permitted for agent-initiated browser navigation.
/// Only `http://`, `https://`, and `about:blank` are allowed; script and local file schemes are rejected.
pub fn is_allowed_agent_navigation_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_BYTES {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower == "about:blank" || lower.starts_with("http://") || lower.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn browser_host_command_roundtrips_all_variants() {
        let cases = [
            BrowserHostCommand {
                request_id: "req-1".to_owned(),
                tab_id: "browser-1".to_owned(),
                command: BrowserHostCommandKind::Navigate {
                    url: "https://example.com".to_owned(),
                },
            },
            BrowserHostCommand {
                request_id: "req-2".to_owned(),
                tab_id: "browser-1".to_owned(),
                command: BrowserHostCommandKind::Eval {
                    script: "document.title".to_owned(),
                },
            },
            BrowserHostCommand {
                request_id: "req-3".to_owned(),
                tab_id: "browser-2".to_owned(),
                command: BrowserHostCommandKind::Inspect {
                    selector: Some("svg.logo".to_owned()),
                },
            },
        ];

        for original in cases {
            let encoded = serde_json::to_value(&original).expect("command encodes");
            let decoded: BrowserHostCommand =
                serde_json::from_value(encoded).expect("command decodes");
            assert_eq!(decoded, original);
        }
    }

    #[test]
    fn browser_eval_and_inspect_results_roundtrip() {
        let eval_res = BrowserEvalResult {
            tab_id: "browser-1".to_owned(),
            url: "https://www.google.com/".to_owned(),
            value: json!({ "updated": true, "text": "Guugle" }),
        };
        let decoded_eval: BrowserEvalResult =
            serde_json::from_value(serde_json::to_value(&eval_res).unwrap()).unwrap();
        assert_eq!(decoded_eval, eval_res);

        let inspect_res = BrowserInspectResult {
            tab_id: "browser-1".to_owned(),
            url: "https://www.google.com/".to_owned(),
            title: "Google".to_owned(),
            selector: Some("svg".to_owned()),
            match_count: 1,
            elements: vec![BrowserElementSnapshot {
                tag: "svg".to_owned(),
                selector: "svg".to_owned(),
                id: None,
                classes: vec!["logo".to_owned()],
                text: "Google".to_owned(),
                outer_html: "<svg>Google</svg>".to_owned(),
                attributes: BTreeMap::from([("aria-label".to_owned(), "Google".to_owned())]),
                x: 100,
                y: 80,
                width: 272,
                height: 92,
            }],
        };
        let decoded_inspect: BrowserInspectResult =
            serde_json::from_value(serde_json::to_value(&inspect_res).unwrap()).unwrap();
        assert_eq!(decoded_inspect, inspect_res);
    }

    #[test]
    fn allowed_agent_navigation_url_rejects_unsafe_schemes() {
        assert!(is_allowed_agent_navigation_url("https://www.google.com/"));
        assert!(is_allowed_agent_navigation_url("http://localhost:3000/app"));
        assert!(is_allowed_agent_navigation_url("about:blank"));
        assert!(!is_allowed_agent_navigation_url(""));
        assert!(!is_allowed_agent_navigation_url("javascript:alert(1)"));
        assert!(!is_allowed_agent_navigation_url("file:///etc/passwd"));
        assert!(!is_allowed_agent_navigation_url("data:text/html,hi"));
    }
}
