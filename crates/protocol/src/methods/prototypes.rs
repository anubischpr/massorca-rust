//! Prototype capture catalog and persistent annotation RPCs (`prototype.list`, `prototype.get`,
//! `prototype.annotate`), offered with [`crate::capabilities::PROTOTYPES`] (PROTO-02, WS-41, decision 0255).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Params: [`PrototypeListParams`]. Result: [`PrototypeList`].
pub const LIST: &str = "prototype.list";
/// Params: [`PrototypeGetParams`]. Result: [`PrototypeSet`].
pub const GET: &str = "prototype.get";
/// Params: [`PrototypeAnnotateParams`]. Result: [`PrototypeAnnotateResult`].
pub const ANNOTATE: &str = "prototype.annotate";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeListParams {
    /// Optional workspace selector (id, name, or path). Absent scans all workspaces in scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Optional project selector (id, name, or path).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Optional agent kind filter (for example `claude`, `codex`, `antigravity`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Include sets marked `archived: true` in their manifest (default: false).
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_archived: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeList {
    #[serde(default)]
    pub sets: Vec<PrototypeSetSummary>,
    /// Count of non-archived prototype sets in the returned scope (WS-41 sidebar badge).
    #[serde(default)]
    pub active_count: u32,
    /// True if per-workspace or catalog scan caps truncated the list.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeDirectionVersion {
    #[serde(default = "default_one")]
    pub version: u32,
    /// Set-relative portable path (`A.html`, `B-v2.html`, ...).
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeDirectionSummary {
    pub letter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradeoff: Option<String>,
    /// Set-relative path of the latest HTML version.
    #[serde(default)]
    pub file: String,
    #[serde(default = "default_one")]
    pub latest_version: u32,
    #[serde(default)]
    pub versions: Vec<PrototypeDirectionVersion>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub starred: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_main: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeSetSummary {
    pub id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_direction: Option<String>,
    #[serde(default)]
    pub direction_count: u32,
    #[serde(default)]
    pub directions: Vec<PrototypeDirectionSummary>,
    #[serde(default)]
    pub pin_count: u32,
    #[serde(default)]
    pub file_count: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_system_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_system_version: Option<u32>,
    /// Workspace-relative portable path of the request folder (for example `prototypes/20261028-201500-k3f9q2`).
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeGetParams {
    /// Request id (for example `20261028-201500-k3f9q2`).
    pub id: String,
    /// Optional workspace selector (id, name, or path) to disambiguate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Include bounded UTF-8 HTML contents of each direction's latest file.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_html: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrototypeFileKind {
    Html,
    Manifest,
    Directions,
    Annotations,
    MergePlan,
    Attachment,
    #[default]
    Other,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeCapturedFile {
    /// Set-relative portable path (`/` separators).
    pub path: String,
    /// Workspace-relative portable path (`prototypes/<id>/<path>`).
    #[serde(default)]
    pub workspace_path: String,
    #[serde(default)]
    pub kind: PrototypeFileKind,
    #[serde(default)]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrototypePin {
    pub id: String,
    /// Direction letter (`A`..`Z`).
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// Element selector or locator inside the prototype document.
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Key-value style/token edits recorded on this element pin.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    /// Set-relative attachment path (e.g. screenshot PNG).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<String>,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrototypeSet {
    pub set: PrototypeSetSummary,
    #[serde(default)]
    pub captured_files: Vec<PrototypeCapturedFile>,
    #[serde(default)]
    pub pins: Vec<PrototypePin>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_merge_plan: bool,
    /// Map from direction letter (`A`, `B`, ...) to bounded HTML source when `include_html` is true.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub direction_html: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrototypeAnnotationAction {
    #[default]
    Upsert,
    Delete,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrototypeAnnotateParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default)]
    pub action: PrototypeAnnotationAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: BTreeMap<String, String>,
    /// Replace existing edits on update instead of merging keys.
    #[serde(default, skip_serializing_if = "is_false")]
    pub replace_edits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrototypeAnnotateResult {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub action: PrototypeAnnotationAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<PrototypePin>,
    #[serde(default)]
    pub pins: Vec<PrototypePin>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_one() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        ANNOTATE, GET, LIST, PrototypeAnnotateParams, PrototypeAnnotateResult,
        PrototypeAnnotationAction, PrototypeFileKind, PrototypeGetParams, PrototypeList,
        PrototypeListParams, PrototypePin, PrototypeSet, PrototypeSetSummary,
    };

    #[test]
    fn method_names_are_stable() {
        assert_eq!(LIST, "prototype.list");
        assert_eq!(GET, "prototype.get");
        assert_eq!(ANNOTATE, "prototype.annotate");
    }

    #[test]
    fn params_and_results_default_optional_fields_and_round_trip() {
        let list_params: PrototypeListParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(list_params, PrototypeListParams::default());
        assert_eq!(serde_json::to_value(&list_params).unwrap(), json!({}));

        let list: PrototypeList = serde_json::from_value(json!({})).unwrap();
        assert!(list.sets.is_empty());
        assert_eq!(list.active_count, 0);
        assert!(!list.truncated);

        let get_params: PrototypeGetParams =
            serde_json::from_value(json!({ "id": "20261028-201500-k3f9q2" })).unwrap();
        assert!(!get_params.include_html);
        assert_eq!(get_params.workspace, None);

        let annotate_params: PrototypeAnnotateParams = serde_json::from_value(json!({
            "id": "20261028-201500-k3f9q2",
            "direction": "A",
            "selector": "button.primary",
            "note": "Make larger"
        }))
        .unwrap();
        assert_eq!(annotate_params.action, PrototypeAnnotationAction::Upsert);
        assert!(!annotate_params.replace_edits);

        let unknown_action: PrototypeAnnotationAction =
            serde_json::from_value(json!("future_action")).unwrap();
        assert_eq!(unknown_action, PrototypeAnnotationAction::Unknown);

        let unknown_kind: PrototypeFileKind =
            serde_json::from_value(json!("future_kind")).unwrap();
        assert_eq!(unknown_kind, PrototypeFileKind::Unknown);

        let result = PrototypeAnnotateResult {
            id: "set-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            action: PrototypeAnnotationAction::Upsert,
            pin: Some(PrototypePin {
                id: "pin-1".to_owned(),
                direction: "A".to_owned(),
                selector: "button.cta".to_owned(),
                ..Default::default()
            }),
            pins: Vec::new(),
        };
        let encoded = serde_json::to_value(&result).unwrap();
        assert_eq!(
            serde_json::from_value::<PrototypeAnnotateResult>(encoded).unwrap(),
            result
        );

        let set: PrototypeSet = serde_json::from_value(json!({
            "set": PrototypeSetSummary {
                id: "set-1".to_owned(),
                workspace_id: "ws-1".to_owned(),
                ..Default::default()
            }
        }))
        .unwrap();
        assert_eq!(set.set.id, "set-1");
        assert!(set.captured_files.is_empty());
        assert!(set.pins.is_empty());
    }
}
