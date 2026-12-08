//! `file.list` and `file.read` (decision 0136): a workspace's files, read-only and held inside its root. Offered with
//! [`crate::capabilities::FILES`]. `file.read_recorded` (REM-27) reads a file a chat's journal records as written, offered
//! with [`crate::capabilities::FILES_RECORDED`]. `file.search` (decision 0185) is offered with [`crate::capabilities::FILE_SEARCH`].

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

/// Params: [`FileListParams`]. Result: [`FileList`].
pub const LIST: &str = "file.list";
/// Params: [`FileReadParams`]. Result: [`FileRead`].
pub const READ: &str = "file.read";
/// Params: [`FileReadRecordedParams`]. Result: [`FileRead`].
pub const READ_RECORDED: &str = "file.read_recorded";
/// Params: [`FileSearchParams`]. Result: [`FileSearch`].
pub const SEARCH: &str = "file.search";
/// Params: [`FileOpenParams`]. Result: [`FileTab`]. Offered with [`crate::capabilities::FILE_TABS`].
pub const OPEN: &str = "file.open";
/// Params: [`FileDiffTabParams`]. Result: [`FileTab`]. Offered with [`crate::capabilities::FILE_TABS`].
pub const DIFF: &str = "file.diff";
/// Params: [`FileTabsParams`]. Result: [`FileTabsList`]. Offered with [`crate::capabilities::FILE_TABS`].
pub const TABS: &str = "file.tabs";

/// Maximum file/diff tabs kept per workspace in the service's in-memory registry.
pub const MAX_TABS_PER_WORKSPACE: usize = 64;

/// Matches returned when the caller sets no limit.
pub const DEFAULT_SEARCH_LIMIT: u32 = 20;
pub const MAX_SEARCH_LIMIT: u32 = 200;

/// Entries listed when the caller sets no limit.
pub const DEFAULT_LIST_LIMIT: u32 = 1_000;
pub const MAX_LIST_LIMIT: u32 = 10_000;
/// The largest file a whole read returns; a larger one answers `too_large` with its size and no bytes.
pub const MAX_READ_BYTES: u64 = 4 << 20;
/// The most bytes one range read returns; a longer `length` is cut to it.
pub const MAX_RANGE_BYTES: u32 = 256 << 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileListParams {
    pub workspace: String,
    /// Workspace-relative, with `/` separators; absent or empty for the workspace root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Clamped to [`MAX_LIST_LIMIT`]; `None` means [`DEFAULT_LIST_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    /// The listed directory as the service spelled it: workspace-relative, `""` for the root.
    pub path: String,
    /// Sorted by name; at most the limit. Entries named `.git` are left out.
    pub entries: Vec<FileEntry>,
    /// More entries exist past the limit.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    /// The name is not valid UTF-8 and was shown with replacement characters.
    #[serde(default, skip_serializing_if = "is_false")]
    pub name_lossy: bool,
    pub kind: FileKind,
    /// Bytes, for a file; a link is not followed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<i64>,
}

/// What an entry is, without following a link. A junction is a `symlink`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    File,
    Dir,
    Symlink,
    Other,
    /// A kind this client does not know, sent by a newer service.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadParams {
    pub workspace: String,
    /// Workspace-relative, with `/` separators.
    pub path: String,
    /// With `length`, asks for a range read; absent with `length` set means 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    /// Clamped to [`MAX_RANGE_BYTES`]; absent with `offset` set means [`MAX_RANGE_BYTES`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u32>,
}

impl FileReadParams {
    /// Whether this asks for a range rather than the whole file.
    pub fn is_range(&self) -> bool {
        self.offset.is_some() || self.length.is_some()
    }
}

/// Params of `file.read_recorded`: a chat session's journal must record the absolute `path` as written by one of its
/// file-writing tools (REM-27). The host opens only the path spelled exactly as the journal spells it. The rule is that
/// the chat recorded the path as written at some point: it is not proof of the file's current content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadRecordedParams {
    /// The chat session whose journal is searched.
    pub session: String,
    /// An absolute path, spelled as the journal spells it. UNC and device paths are refused.
    pub path: String,
}

/// One file's bytes, or its size alone when a whole read is over [`MAX_READ_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRead {
    /// The file as the service spelled its path: workspace-relative, with `/` separators.
    pub path: String,
    /// Bytes of the whole file.
    pub size: u64,
    /// Where the returned bytes start; 0 for a whole read.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u64,
    /// The returned bytes, base64; absent when the file is too large.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    /// The returned bytes hold a NUL byte, so they are likely not text.
    #[serde(default, skip_serializing_if = "is_false")]
    pub binary: bool,
    /// A whole read of a file over [`MAX_READ_BYTES`]: `size` is known, and no bytes are sent.
    #[serde(default, skip_serializing_if = "is_false")]
    pub too_large: bool,
}

impl FileRead {
    /// The bytes `content_base64` carries; `None` when no bytes were sent.
    pub fn decoded(&self) -> Option<Vec<u8>> {
        STANDARD.decode(self.content_base64.as_deref()?).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSearchParams {
    pub workspace: String,
    /// Matched without case against names and workspace-relative paths; empty or blank is refused.
    pub query: String,
    /// Clamped to [`MAX_SEARCH_LIMIT`]; `None` means [`DEFAULT_SEARCH_LIMIT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Files and folders of a workspace whose name or path holds the query, best first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileSearch {
    /// At most the limit: a name equal to the query, then one starting with it, then one holding it, then a path
    /// holding it; ties by shorter path, then byte order.
    pub matches: Vec<FileMatch>,
    /// The limit or the walk's budget cut the results.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileMatch {
    /// Workspace-relative, with `/` separators.
    pub path: String,
    /// The name is not valid UTF-8 and was shown with replacement characters.
    #[serde(default, skip_serializing_if = "is_false")]
    pub path_lossy: bool,
    pub kind: FileKind,
}

/// Whether `bytes` look binary: they hold a NUL byte.
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTabKind {
    File,
    Diff,
    /// A tab kind this client does not know, sent by a newer service.
    #[serde(other)]
    Unknown,
}

/// Which git comparison a `file.diff` tab displays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum FileDiffTarget {
    Unstaged,
    Staged,
    Head,
    Range {
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTab {
    pub id: String,
    pub workspace_id: String,
    pub kind: FileTabKind,
    /// Workspace-relative portable path (`/` separators).
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub focus: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub active: bool,
    /// Comparison mode when `kind` is [`FileTabKind::Diff`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_target: Option<FileDiffTarget>,
    /// Linked browser tab id when `file.open --preview` opened an HTML preview in the browser pane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_tab_id: Option<String>,
    /// Preview URL when `preview` opened a browser preview tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOpenParams {
    pub workspace: String,
    /// Workspace-relative path, with `/` separators.
    pub path: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub focus: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffTabParams {
    pub workspace: String,
    /// Workspace-relative path, with `/` separators.
    pub path: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub staged: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub head: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub preview: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub focus: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTabsParams {
    /// Optional workspace selector; absent lists across workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTabsList {
    pub tabs: Vec<FileTab>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab_id: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        DIFF, FileDiffTabParams, FileDiffTarget, FileEntry, FileKind, FileList, FileListParams,
        FileMatch, FileOpenParams, FileRead, FileReadParams, FileReadRecordedParams, FileSearch,
        FileSearchParams, FileTab, FileTabKind, FileTabsList, FileTabsParams, OPEN, READ_RECORDED,
        TABS,
    };

    #[test]
    fn search_keeps_its_wire_shape() {
        let params: FileSearchParams =
            serde_json::from_value(json!({ "workspace": "w", "query": "main" })).unwrap();
        assert_eq!(params.limit, None);
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({ "workspace": "w", "query": "main" })
        );
        let found = FileSearch {
            matches: vec![FileMatch {
                path: "src/main.rs".to_owned(),
                path_lossy: false,
                kind: FileKind::File,
            }],
            truncated: false,
        };
        assert_eq!(
            serde_json::to_value(&found).unwrap(),
            json!({ "matches": [{ "path": "src/main.rs", "kind": "file" }] })
        );
        let newer: FileSearch = serde_json::from_value(
            json!({ "matches": [{ "path": "x", "kind": "socket_v2" }], "truncated": true }),
        )
        .unwrap();
        assert!(newer.truncated);
        assert_eq!(newer.matches[0].kind, FileKind::Unknown);
    }

    #[test]
    fn params_decode_without_their_optional_fields() {
        let list: FileListParams = serde_json::from_value(json!({ "workspace": "w" })).unwrap();
        assert_eq!(list.path, None);
        assert_eq!(list.limit, None);
        let read: FileReadParams =
            serde_json::from_value(json!({ "workspace": "w", "path": "a.txt" })).unwrap();
        assert!(!read.is_range());
        let range: FileReadParams =
            serde_json::from_value(json!({ "workspace": "w", "path": "a", "offset": 4 })).unwrap();
        assert!(range.is_range());
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            json!({ "workspace": "w", "path": "a.txt" })
        );
    }

    #[test]
    fn recorded_read_params_keep_their_wire_shape() {
        let params = FileReadRecordedParams {
            session: "s".to_owned(),
            path: "/work/out.html".to_owned(),
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            json!({ "session": "s", "path": "/work/out.html" })
        );
        assert_eq!(READ_RECORDED, "file.read_recorded");
    }

    #[test]
    fn results_keep_their_wire_shape_and_decode_from_an_older_or_newer_service() {
        let list = FileList {
            path: String::new(),
            entries: vec![FileEntry {
                name: "a.txt".to_owned(),
                name_lossy: false,
                kind: FileKind::File,
                size: Some(3),
                modified_ms: None,
            }],
            truncated: false,
        };
        assert_eq!(
            serde_json::to_value(&list).unwrap(),
            json!({ "path": "", "entries": [{ "name": "a.txt", "kind": "file", "size": 3 }] })
        );
        let newer: FileEntry =
            serde_json::from_value(json!({ "name": "x", "kind": "socket_v2" })).unwrap();
        assert_eq!(newer.kind, FileKind::Unknown);

        let read: FileRead =
            serde_json::from_value(json!({ "path": "a.txt", "size": 9, "too_large": true }))
                .unwrap();
        assert!(read.too_large);
        assert_eq!(read.offset, 0);
        assert_eq!(read.decoded(), None);
        let bytes: FileRead = serde_json::from_value(
            json!({ "path": "a", "size": 2, "offset": 1, "content_base64": "AA==", "binary": true }),
        )
        .unwrap();
        assert_eq!(bytes.decoded(), Some(vec![0]));
        assert!(bytes.binary);
    }

    #[test]
    fn file_and_diff_tabs_keep_their_wire_shape_and_decode_from_older_or_newer_peers() {
        assert_eq!(OPEN, "file.open");
        assert_eq!(DIFF, "file.diff");
        assert_eq!(TABS, "file.tabs");

        let open: FileOpenParams =
            serde_json::from_value(json!({ "workspace": "w", "path": "index.html" })).unwrap();
        assert!(!open.preview);
        assert!(!open.focus);
        assert_eq!(
            serde_json::to_value(&open).unwrap(),
            json!({ "workspace": "w", "path": "index.html" })
        );

        let diff: FileDiffTabParams = serde_json::from_value(
            json!({ "workspace": "w", "path": "src/lib.rs", "staged": true, "preview": true }),
        )
        .unwrap();
        assert!(diff.staged);
        assert!(diff.preview);
        assert!(!diff.head);

        let tab: FileTab = serde_json::from_value(json!({
            "id": "ftab-1",
            "workspace_id": "w",
            "kind": "notebook_v2",
            "path": "src/lib.rs",
            "diff_target": { "mode": "range", "from": "HEAD~1" }
        }))
        .unwrap();
        assert_eq!(tab.kind, FileTabKind::Unknown);
        assert_eq!(
            tab.diff_target,
            Some(FileDiffTarget::Range {
                from: "HEAD~1".to_owned(),
                to: None
            })
        );

        let list = FileTabsList {
            tabs: vec![FileTab {
                id: "ftab-2".to_owned(),
                workspace_id: "w".to_owned(),
                kind: FileTabKind::Diff,
                path: "README.md".to_owned(),
                title: Some("README.md".to_owned()),
                preview: true,
                focus: true,
                active: true,
                diff_target: Some(FileDiffTarget::Unstaged),
                browser_tab_id: None,
                preview_url: None,
                created_at_ms: 10,
                updated_at_ms: 10,
            }],
            active_tab_id: Some("ftab-2".to_owned()),
        };
        let encoded = serde_json::to_value(&list).unwrap();
        assert_eq!(
            serde_json::from_value::<FileTabsList>(encoded).unwrap(),
            list
        );

        let tabs_params: FileTabsParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(tabs_params.workspace, None);
    }
}
