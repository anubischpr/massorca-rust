//! Browser tab RPCs (`browser.open`, `browser.list`, `browser.switch`, `browser.close`), offered with
//! [`crate::capabilities::BROWSER_TABS`] (decision 0254).

use serde::{Deserialize, Serialize};

/// Params: [`BrowserOpenParams`]. Result: [`BrowserTab`].
pub const OPEN: &str = "browser.open";
/// Params: [`BrowserListParams`]. Result: [`BrowserList`].
pub const LIST: &str = "browser.list";
/// Params: [`BrowserSwitchParams`]. Result: [`BrowserTab`].
pub const SWITCH: &str = "browser.switch";
/// Params: [`BrowserCloseParams`]. Result: [`BrowserClosed`].
pub const CLOSE: &str = "browser.close";

/// Maximum browser tabs kept per workspace in the service's in-memory registry.
pub const MAX_TABS_PER_WORKSPACE: usize = 64;

/// Maximum URL length accepted by `browser.open`.
pub const MAX_URL_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub workspace_id: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub active: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview: bool,
    /// Original localhost URL when `preview` mapped it onto `<label>.orca.localhost`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_url: Option<String>,
    /// Stable `<label>.orca.localhost` host assigned for worktree preview, when `preview` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_host: Option<String>,
    /// Workspace-relative path when opened via `file.open --preview`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserOpenParams {
    /// Workspace id, name or path.
    pub workspace: String,
    /// Target URL (`http://`, `https://`, or `about:blank`). Absent defaults to `about:blank`, or
    /// maps `port` when `port` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Optional tab title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Map a localhost target or `port` to a stable `<label>.orca.localhost` preview URL (BRW-07).
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview: bool,
    /// Localhost TCP port to open; combined with `preview` maps to `<label>.orca.localhost:<port>/`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Activate the opened tab in the workspace (default: true).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub activate: bool,
}

impl Default for BrowserOpenParams {
    fn default() -> Self {
        Self {
            workspace: String::new(),
            url: None,
            title: None,
            preview: false,
            port: None,
            activate: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserListParams {
    /// Optional workspace selector (id, name or path). Absent lists across workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserList {
    pub tabs: Vec<BrowserTab>,
    /// Active tab id for the filtered workspace, when `workspace` was given and a tab is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserSwitchParams {
    pub tab: String,
    /// Optional workspace selector to assert the tab belongs to that workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserCloseParams {
    pub tab: String,
    /// Optional workspace selector to assert the tab belongs to that workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserClosed {
    pub tab_id: String,
    pub workspace_id: String,
    /// Tab that became active after closing the previous active tab, if any remain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        BrowserCloseParams, BrowserClosed, BrowserList, BrowserListParams, BrowserOpenParams,
        BrowserSwitchParams, BrowserTab, CLOSE, LIST, OPEN, SWITCH,
    };

    #[test]
    fn method_names_are_stable() {
        assert_eq!(OPEN, "browser.open");
        assert_eq!(LIST, "browser.list");
        assert_eq!(SWITCH, "browser.switch");
        assert_eq!(CLOSE, "browser.close");
    }

    #[test]
    fn open_params_default_activate_and_omit_false_defaults() {
        let minimal: BrowserOpenParams =
            serde_json::from_value(json!({ "workspace": "ws-1" })).unwrap();
        assert_eq!(minimal.workspace, "ws-1");
        assert!(minimal.activate);
        assert!(!minimal.preview);
        assert_eq!(minimal.url, None);
        assert_eq!(minimal.port, None);
        assert_eq!(
            serde_json::to_value(&minimal).unwrap(),
            json!({ "workspace": "ws-1" })
        );

        let background = BrowserOpenParams {
            workspace: "ws-1".to_owned(),
            url: Some("http://localhost:5173/".to_owned()),
            title: Some("App".to_owned()),
            preview: true,
            port: Some(5173),
            activate: false,
        };
        let encoded = serde_json::to_value(&background).unwrap();
        assert_eq!(
            encoded,
            json!({
                "workspace": "ws-1",
                "url": "http://localhost:5173/",
                "title": "App",
                "preview": true,
                "port": 5173,
                "activate": false,
            })
        );
        assert_eq!(
            serde_json::from_value::<BrowserOpenParams>(encoded).unwrap(),
            background
        );
    }

    #[test]
    fn tab_list_switch_and_close_keep_their_wire_shapes() {
        let minimal_tab: BrowserTab = serde_json::from_value(json!({
            "id": "btab-1",
            "workspace_id": "ws-1",
            "url": "https://example.com"
        }))
        .unwrap();
        assert!(!minimal_tab.active);
        assert!(!minimal_tab.preview);
        assert_eq!(minimal_tab.created_at_ms, 0);

        let list = BrowserList {
            tabs: vec![BrowserTab {
                active: true,
                preview: true,
                preview_host: Some("feature.orca.localhost".to_owned()),
                target_url: Some("http://localhost:3000/".to_owned()),
                ..minimal_tab
            }],
            active_tab_id: Some("btab-1".to_owned()),
        };
        let encoded = serde_json::to_value(&list).unwrap();
        assert_eq!(
            serde_json::from_value::<BrowserList>(encoded).unwrap(),
            list
        );

        let list_params: BrowserListParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(list_params.workspace, None);

        let switch_params: BrowserSwitchParams =
            serde_json::from_value(json!({ "tab": "btab-1" })).unwrap();
        assert_eq!(switch_params.workspace, None);

        let close_params: BrowserCloseParams =
            serde_json::from_value(json!({ "tab": "btab-1", "workspace": "ws-1" })).unwrap();
        assert_eq!(close_params.workspace.as_deref(), Some("ws-1"));

        let closed: BrowserClosed =
            serde_json::from_value(json!({ "tab_id": "btab-1", "workspace_id": "ws-1" })).unwrap();
        assert_eq!(closed.active_tab_id, None);
    }
}
