//! Prototype request folder and capture manifest contract (PROTO-02, decision 0255).
//!
//! Each prototype request lives in `<workspace>/prototypes/<request-id>/` (or
//! `<workspace>/visuals/prototypes/<request-id>/`) and contains a `request.json` and/or
//! `manifest.json`, lettered HTML direction files (`A.html`, `B.html`, `B-v2.html`, ...),
//! optional `directions.json` metadata, optional `merge-plan.json`, optional attachments, and
//! persistent element annotation pins in `annotations.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::location::Refusal;
use crate::open::{Bounded, ContainedRoot, Containment, read_bounded};
use crate::pinned_dir::{EntryKind, PinnedDir};
use crate::spelling::{PathRefusal, Spelling, spell};

/// Primary directory under a workspace root holding prototype request folders.
pub const PROTOTYPES_DIR: &str = "prototypes";
/// Secondary visuals directory under a workspace root holding prototype request folders.
pub const VISUALS_PROTOTYPES_DIR: &str = "visuals/prototypes";

/// Primary request metadata file in a prototype set folder.
pub const REQUEST_FILE: &str = "request.json";
/// Alternative/supplementary capture manifest file in a prototype set folder.
pub const MANIFEST_FILE: &str = "manifest.json";
/// Optional per-direction metadata file (`name`, `tradeoff`).
pub const DIRECTIONS_FILE: &str = "directions.json";
/// Persistent element annotation pins file in a prototype set folder.
pub const ANNOTATIONS_FILE: &str = "annotations.json";
/// Optional merge plan file in a prototype set folder.
pub const MERGE_PLAN_FILE: &str = "merge-plan.json";

/// Maximum prototype sets scanned per workspace during `prototype.list` (PROTO-03).
pub const MAX_SETS_PER_WORKSPACE: usize = 128;
/// Maximum JSON manifest/annotation size read from disk.
pub const MAX_JSON_BYTES: u64 = 1 << 20;
/// Maximum HTML direction file size returned inline when `include_html` is requested.
pub const MAX_HTML_BYTES: u64 = 2 << 20;
const MAX_WALK_DEPTH: usize = 4;
const MAX_SET_FILES: usize = 256;
const ANNOTATIONS_SCHEMA_VERSION: u32 = 1;

/// Why a prototype folder read or annotation update was refused or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrototypeContractError {
    InvalidPath { path: String, reason: String },
    NotFound { id: String },
    PinNotFound { id: String, pin_id: String },
    InvalidManifest { path: String, message: String },
    InvalidParams { message: String },
    OutsideWorkspace { path: String },
    GitFolder { path: String },
    Io { path: String, message: String },
}

impl fmt::Display for PrototypeContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { path, reason } => {
                write!(f, "invalid prototype path `{path}`: {reason}")
            }
            Self::NotFound { id } => write!(f, "no prototype set with id `{id}`"),
            Self::PinNotFound { id, pin_id } => {
                write!(f, "no annotation pin `{pin_id}` on prototype set `{id}`")
            }
            Self::InvalidManifest { path, message } => {
                write!(f, "invalid prototype manifest `{path}`: {message}")
            }
            Self::InvalidParams { message } => write!(f, "{message}"),
            Self::OutsideWorkspace { path } => {
                write!(f, "prototype path `{path}` escapes workspace root")
            }
            Self::GitFolder { path } => {
                write!(f, "prototype path `{path}` touches a git directory")
            }
            Self::Io { path, message } => write!(f, "failed reading `{path}`: {message}"),
        }
    }
}

impl std::error::Error for PrototypeContractError {}

/// Raw `request.json` / `manifest.json` capture metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrototypeRequestManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(
        default,
        alias = "chat",
        alias = "chat_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub session_id: Option<String>,
    #[serde(default, alias = "project", skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default, alias = "workspace", skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_system_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub design_system_version: Option<u32>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_direction: Option<String>,
    #[serde(default)]
    pub starred_directions: Vec<String>,
    #[serde(default)]
    pub directions: Vec<ManifestDirectionEntry>,
    #[serde(default)]
    pub captured_files: Vec<String>,
}

/// A direction entry declared inside `request.json`, `manifest.json`, or `directions.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestDirectionEntry {
    #[serde(default)]
    pub letter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tradeoff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

/// `directions.json` supports either an object map `{ "A": { name, tradeoff } }`,
/// an array `[ { letter, name, tradeoff } ]`, or `{ "directions": [...] }`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum DirectionsDocument {
    List(Vec<ManifestDirectionEntry>),
    Wrapped {
        directions: Vec<ManifestDirectionEntry>,
    },
    Map(BTreeMap<String, ManifestDirectionMeta>),
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ManifestDirectionMeta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tradeoff: Option<String>,
    #[serde(default)]
    file: Option<String>,
}

/// Persistent `annotations.json` stored inside a prototype set folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrototypeAnnotationsFile {
    #[serde(default = "default_annotations_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub updated_at_ms: i64,
    #[serde(default)]
    pub pins: Vec<PrototypePinRecord>,
}

impl Default for PrototypeAnnotationsFile {
    fn default() -> Self {
        Self {
            schema_version: ANNOTATIONS_SCHEMA_VERSION,
            updated_at_ms: 0,
            pins: Vec::new(),
        }
    }
}

fn default_annotations_schema_version() -> u32 {
    ANNOTATIONS_SCHEMA_VERSION
}

/// A persisted element annotation pin in `annotations.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrototypePinRecord {
    pub id: String,
    pub direction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    pub selector: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub edits: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<String>,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrototypeFileCategory {
    Html,
    Manifest,
    Directions,
    Annotations,
    MergePlan,
    Attachment,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedFileRecord {
    pub path: String,
    pub workspace_path: String,
    pub kind: PrototypeFileCategory,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionVersionRecord {
    pub version: u32,
    pub file: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectionRecord {
    pub letter: String,
    pub name: Option<String>,
    pub tradeoff: Option<String>,
    pub file: String,
    pub latest_version: u32,
    pub versions: Vec<DirectionVersionRecord>,
    pub starred: bool,
    pub is_main: bool,
}

/// Complete resolved prototype set read deterministically from disk.
#[derive(Debug, Clone, PartialEq)]
pub struct PrototypeSetRecord {
    pub id: String,
    pub folder: String,
    pub title: String,
    pub prompt: Option<String>,
    pub agent: Option<String>,
    pub session_id: Option<String>,
    pub project_id: Option<String>,
    pub project_name: Option<String>,
    pub main_direction: Option<String>,
    pub directions: Vec<DirectionRecord>,
    pub captured_files: Vec<CapturedFileRecord>,
    pub pins: Vec<PrototypePinRecord>,
    pub has_merge_plan: bool,
    pub archived: bool,
    pub design_system_mode: Option<String>,
    pub design_system_version: Option<u32>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub direction_html: BTreeMap<String, String>,
}

/// Output of scanning one workspace root for prototype sets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkspacePrototypeScan {
    pub sets: Vec<PrototypeSetRecord>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMutationKind {
    Upsert,
    Delete,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnnotateSetInput {
    pub id: String,
    pub action: PinMutationKind,
    pub pin_id: Option<String>,
    pub direction: Option<String>,
    pub version: Option<u32>,
    pub selector: Option<String>,
    pub element_kind: Option<String>,
    pub label: Option<String>,
    pub note: Option<String>,
    pub edits: BTreeMap<String, String>,
    pub replace_edits: bool,
    pub viewport: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub attachment: Option<String>,
    pub now_ms: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AnnotateSetOutput {
    pub pin: PrototypePinRecord,
    pub pins: Vec<PrototypePinRecord>,
}

/// Validates a prototype request id (single portable folder segment, no `.` or `..` or `.git`).
pub fn validate_request_id(id: &str) -> Result<&str, PrototypeContractError> {
    if id.is_empty() || id.trim() != id {
        return Err(PrototypeContractError::InvalidPath {
            path: id.to_owned(),
            reason: "request id must be non-empty without surrounding whitespace".to_owned(),
        });
    }
    if id.contains('/') || id.contains('\\') || id.contains(':') {
        return Err(PrototypeContractError::InvalidPath {
            path: id.to_owned(),
            reason: "request id must be a single path segment".to_owned(),
        });
    }
    if id == "." || id == ".." {
        return Err(PrototypeContractError::InvalidPath {
            path: id.to_owned(),
            reason: "`.` and `..` segments are not valid prototype paths".to_owned(),
        });
    }
    match spell(id, Spelling::Portable) {
        Ok(spelled) if spelled == id && !spelled.is_empty() => Ok(id),
        Ok(_) => Err(PrototypeContractError::InvalidPath {
            path: id.to_owned(),
            reason: "request id must already be in canonical form".to_owned(),
        }),
        Err(PathRefusal::GitPart) => Err(PrototypeContractError::GitFolder {
            path: id.to_owned(),
        }),
        Err(PathRefusal::Nul | PathRefusal::Outside) => Err(PrototypeContractError::InvalidPath {
            path: id.to_owned(),
            reason: "request id contains disallowed characters or reserved names".to_owned(),
        }),
    }
}

/// Validates a set-relative prototype path; rejects `.` and `..` segments, `.git`, roots, and NUL.
pub fn validate_prototype_rel_path(path: &str) -> Result<String, PrototypeContractError> {
    if path.is_empty() || path.contains('\0') || path.contains('\\') || path.contains(':') {
        return Err(PrototypeContractError::InvalidPath {
            path: path.to_owned(),
            reason: "prototype path must be a non-empty relative `/` path".to_owned(),
        });
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(PrototypeContractError::InvalidPath {
            path: path.to_owned(),
            reason: "prototype path cannot start or end with `/`".to_owned(),
        });
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PrototypeContractError::InvalidPath {
                path: path.to_owned(),
                reason: "`.` and `..` segments are not prototype paths".to_owned(),
            });
        }
    }
    match spell(path, Spelling::Portable) {
        Ok(spelled) if !spelled.is_empty() => Ok(spelled),
        Ok(_) => Err(PrototypeContractError::InvalidPath {
            path: path.to_owned(),
            reason: "prototype path cannot be empty".to_owned(),
        }),
        Err(PathRefusal::GitPart) => Err(PrototypeContractError::GitFolder {
            path: path.to_owned(),
        }),
        Err(PathRefusal::Nul | PathRefusal::Outside) => {
            Err(PrototypeContractError::OutsideWorkspace {
                path: path.to_owned(),
            })
        }
    }
}

/// Parses direction HTML filenames per PROTO-02 (`A.html` -> `("A", 1)`, `B-v2.html` -> `("B", 2)`).
pub fn parse_direction_filename(name: &str) -> Option<(String, u32)> {
    let stem = name.strip_suffix(".html")?;
    let mut chars = stem.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_uppercase() {
        return None;
    }
    let rest = chars.as_str();
    if rest.is_empty() {
        return Some((letter.to_string(), 1));
    }
    let version_str = rest.strip_prefix("-v")?;
    if version_str.is_empty() || version_str.starts_with('0') {
        return None;
    }
    let version: u32 = version_str.parse().ok()?;
    (version >= 2).then(|| (letter.to_string(), version))
}

/// Scans `workspace_root` for prototype sets under `prototypes/` and `visuals/prototypes/`.
pub fn scan_workspace_prototypes(
    workspace_root: &Path,
) -> Result<WorkspacePrototypeScan, PrototypeContractError> {
    if !workspace_root.is_dir() {
        return Ok(WorkspacePrototypeScan::default());
    }
    let root = ContainedRoot::new(workspace_root)
        .map_err(|err| io_err(workspace_root, err))?
        .refusing_git_dirs();

    let mut candidates: Vec<(String, String)> = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for container in [PROTOTYPES_DIR, VISUALS_PROTOTYPES_DIR] {
        let Some(dir) = open_dir_if_exists(&root, container)? else {
            continue;
        };
        let items = dir.items().map_err(|err| io_err(workspace_root, err))?;
        let mut names = Vec::new();
        for item in items {
            let Some(details) = dir.describe(&item) else {
                continue;
            };
            if details.kind != EntryKind::Dir || details.reparse_point {
                continue;
            }
            let Some(name) = item.name.to_str() else {
                continue;
            };
            if validate_request_id(name).is_ok() && seen_ids.insert(name.to_owned()) {
                names.push(name.to_owned());
            }
        }
        names.sort_by(|a, b| b.cmp(a));
        for name in names {
            candidates.push((container.to_owned(), name));
        }
    }

    // Re-sort all candidates by request id descending (newest timestamp prefix first).
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut scan = WorkspacePrototypeScan::default();
    for (container, id) in candidates {
        if scan.sets.len() >= MAX_SETS_PER_WORKSPACE {
            scan.truncated = true;
            break;
        }
        let folder_rel = format!("{container}/{id}");
        match read_set_at(&root, &folder_rel, &id, false) {
            Ok(Some(set)) => scan.sets.push(set),
            Ok(None) => {}
            // Skip malformed sets during listing so one bad manifest never breaks the catalog.
            Err(PrototypeContractError::InvalidManifest { .. }) => {}
            Err(err) => return Err(err),
        }
    }

    sort_sets(&mut scan.sets);
    Ok(scan)
}

/// Reads a single prototype set by `id` from `workspace_root`, optionally including direction HTML.
pub fn read_prototype_set(
    workspace_root: &Path,
    id: &str,
    include_html: bool,
) -> Result<PrototypeSetRecord, PrototypeContractError> {
    let id = validate_request_id(id)?;
    if !workspace_root.is_dir() {
        return Err(PrototypeContractError::NotFound { id: id.to_owned() });
    }
    let root = ContainedRoot::new(workspace_root)
        .map_err(|err| io_err(workspace_root, err))?
        .refusing_git_dirs();

    for container in [PROTOTYPES_DIR, VISUALS_PROTOTYPES_DIR] {
        let folder_rel = format!("{container}/{id}");
        if let Some(set) = read_set_at(&root, &folder_rel, id, include_html)? {
            return Ok(set);
        }
    }

    Err(PrototypeContractError::NotFound { id: id.to_owned() })
}

/// Saves, updates, or deletes an annotation pin in `<set>/annotations.json` atomically.
pub fn annotate_prototype_set(
    workspace_root: &Path,
    input: AnnotateSetInput,
) -> Result<AnnotateSetOutput, PrototypeContractError> {
    let id = validate_request_id(&input.id)?.to_owned();
    if !workspace_root.is_dir() {
        return Err(PrototypeContractError::NotFound { id });
    }
    let root = ContainedRoot::new(workspace_root)
        .map_err(|err| io_err(workspace_root, err))?
        .refusing_git_dirs();

    let Some(folder_rel) = locate_set_folder(&root, &id)? else {
        return Err(PrototypeContractError::NotFound { id });
    };
    let set_dir = root.canonical().join(&folder_rel);
    let annotations_rel = format!("{folder_rel}/{ANNOTATIONS_FILE}");

    let mut doc = read_json_optional::<PrototypeAnnotationsFile>(&root, &annotations_rel)?
        .unwrap_or_default();

    if let Some(attachment) = input.attachment.as_deref() {
        validate_prototype_rel_path(attachment)?;
    }

    let affected_pin = match input.action {
        PinMutationKind::Upsert => apply_upsert(&mut doc, &input)?,
        PinMutationKind::Delete => apply_delete(&mut doc, &id, &input)?,
    };

    doc.schema_version = ANNOTATIONS_SCHEMA_VERSION;
    doc.updated_at_ms = input.now_ms;
    sort_pins(&mut doc.pins);

    let annotations_path = set_dir.join(ANNOTATIONS_FILE);
    write_json_atomic(&set_dir, &annotations_path, &doc)?;

    Ok(AnnotateSetOutput {
        pin: affected_pin,
        pins: doc.pins,
    })
}

fn locate_set_folder(
    root: &ContainedRoot,
    id: &str,
) -> Result<Option<String>, PrototypeContractError> {
    for container in [PROTOTYPES_DIR, VISUALS_PROTOTYPES_DIR] {
        let folder_rel = format!("{container}/{id}");
        if open_dir_if_exists(root, &folder_rel)?.is_some()
            && (has_file(root, &format!("{folder_rel}/{REQUEST_FILE}"))?
                || has_file(root, &format!("{folder_rel}/{MANIFEST_FILE}"))?)
        {
            return Ok(Some(folder_rel));
        }
    }
    Ok(None)
}

fn has_file(root: &ContainedRoot, rel: &str) -> Result<bool, PrototypeContractError> {
    let located = root.locate(rel).map_err(|err| io_err_str(rel, err))?;
    let Some(located) = located else {
        return Ok(false);
    };
    match root.open_file(&[], &located) {
        Ok(Some(_)) => Ok(true),
        Ok(None) | Err(Containment::Refused(Refusal::Directory)) => Ok(false),
        Err(err) => Err(map_containment(rel, err)),
    }
}

fn apply_upsert(
    doc: &mut PrototypeAnnotationsFile,
    input: &AnnotateSetInput,
) -> Result<PrototypePinRecord, PrototypeContractError> {
    let direction = normalize_direction_required(input.direction.as_deref())?;
    let selector = input
        .selector
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrototypeContractError::InvalidParams {
            message: "selector is required when saving an annotation pin".to_owned(),
        })?
        .to_owned();

    let requested_id = input
        .pin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let existing_idx = if let Some(ref pid) = requested_id {
        doc.pins.iter().position(|pin| pin.id == *pid)
    } else {
        doc.pins.iter().position(|pin| {
            pin.direction == direction && pin.version == input.version && pin.selector == selector
        })
    };

    if let Some(idx) = existing_idx {
        let pin = &mut doc.pins[idx];
        pin.direction = direction;
        if input.version.is_some() {
            pin.version = input.version;
        }
        pin.selector = selector;
        if let Some(ref kind) = input.element_kind {
            pin.element_kind = clean_opt(kind);
        }
        if let Some(ref label) = input.label {
            pin.label = clean_opt(label);
        }
        if let Some(ref note) = input.note {
            pin.note = clean_opt(note);
        }
        if input.replace_edits {
            pin.edits = cleaned_edits(&input.edits);
        } else if !input.edits.is_empty() {
            for (k, v) in &input.edits {
                let key = k.trim();
                if key.is_empty() {
                    continue;
                }
                if v.is_empty() {
                    pin.edits.remove(key);
                } else {
                    pin.edits.insert(key.to_owned(), v.clone());
                }
            }
        }
        if let Some(ref viewport) = input.viewport {
            pin.viewport = clean_opt(viewport);
        }
        if input.x.is_some() {
            pin.x = input.x;
        }
        if input.y.is_some() {
            pin.y = input.y;
        }
        if let Some(ref attachment) = input.attachment {
            pin.attachment = clean_opt(attachment);
        }
        pin.updated_at_ms = input.now_ms;
        return Ok(pin.clone());
    }

    let id = match requested_id {
        Some(id) => id,
        None => next_pin_id(&doc.pins),
    };
    let pin = PrototypePinRecord {
        id,
        direction,
        version: input.version,
        selector,
        element_kind: input.element_kind.as_deref().and_then(clean_opt),
        label: input.label.as_deref().and_then(clean_opt),
        note: input.note.as_deref().and_then(clean_opt),
        edits: cleaned_edits(&input.edits),
        viewport: input.viewport.as_deref().and_then(clean_opt),
        x: input.x,
        y: input.y,
        attachment: input.attachment.as_deref().and_then(clean_opt),
        created_at_ms: input.now_ms,
        updated_at_ms: input.now_ms,
    };
    doc.pins.push(pin.clone());
    Ok(pin)
}

fn apply_delete(
    doc: &mut PrototypeAnnotationsFile,
    set_id: &str,
    input: &AnnotateSetInput,
) -> Result<PrototypePinRecord, PrototypeContractError> {
    let idx = if let Some(pin_id) = input
        .pin_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        doc.pins
            .iter()
            .position(|pin| pin.id == pin_id)
            .ok_or_else(|| PrototypeContractError::PinNotFound {
                id: set_id.to_owned(),
                pin_id: pin_id.to_owned(),
            })?
    } else {
        let direction = normalize_direction_required(input.direction.as_deref())?;
        let selector = input
            .selector
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| PrototypeContractError::InvalidParams {
                message:
                    "either pin_id or both direction and selector are required to delete a pin"
                        .to_owned(),
            })?;
        doc.pins
            .iter()
            .position(|pin| {
                pin.direction == direction
                    && pin.selector == selector
                    && (input.version.is_none() || pin.version == input.version)
            })
            .ok_or_else(|| PrototypeContractError::PinNotFound {
                id: set_id.to_owned(),
                pin_id: format!("{direction}:{selector}"),
            })?
    };
    Ok(doc.pins.remove(idx))
}

fn normalize_direction_required(raw: Option<&str>) -> Result<String, PrototypeContractError> {
    let trimmed = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PrototypeContractError::InvalidParams {
            message: "direction is required".to_owned(),
        })?;
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return Err(PrototypeContractError::InvalidParams {
            message: format!("invalid direction `{trimmed}`"),
        });
    }
    if trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
        Ok(trimmed.to_ascii_uppercase())
    } else {
        Ok(trimmed.to_owned())
    }
}

fn clean_opt(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn cleaned_edits(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    raw.iter()
        .filter_map(|(k, v)| {
            let key = k.trim();
            (!key.is_empty() && !v.is_empty()).then(|| (key.to_owned(), v.clone()))
        })
        .collect()
}

fn next_pin_id(existing: &[PrototypePinRecord]) -> String {
    let used: BTreeSet<&str> = existing.iter().map(|pin| pin.id.as_str()).collect();
    let mut seq = 1usize;
    loop {
        let candidate = format!("pin-{seq}");
        if !used.contains(candidate.as_str()) {
            return candidate;
        }
        seq += 1;
    }
}

fn write_json_atomic<T: Serialize>(
    dir: &Path,
    dest: &Path,
    value: &T,
) -> Result<(), PrototypeContractError> {
    let mut json =
        serde_json::to_string_pretty(value).map_err(|err| PrototypeContractError::Io {
            path: dest.display().to_string(),
            message: err.to_string(),
        })?;
    json.push('\n');
    let mut temp = NamedTempFile::new_in(dir).map_err(|err| io_err(dest, err))?;
    temp.write_all(json.as_bytes())
        .map_err(|err| io_err(dest, err))?;
    temp.as_file().sync_all().map_err(|err| io_err(dest, err))?;
    temp.persist(dest).map_err(|err| io_err(dest, err.error))?;
    Ok(())
}

fn read_set_at(
    root: &ContainedRoot,
    folder_rel: &str,
    id: &str,
    include_html: bool,
) -> Result<Option<PrototypeSetRecord>, PrototypeContractError> {
    if open_dir_if_exists(root, folder_rel)?.is_none() {
        return Ok(None);
    }

    let request_rel = format!("{folder_rel}/{REQUEST_FILE}");
    let manifest_rel = format!("{folder_rel}/{MANIFEST_FILE}");
    let request_meta: Option<PrototypeRequestManifest> = read_json_optional(root, &request_rel)?;
    let manifest_meta: Option<PrototypeRequestManifest> = read_json_optional(root, &manifest_rel)?;
    if request_meta.is_none() && manifest_meta.is_none() {
        return Ok(None);
    }
    let meta = merge_manifests(request_meta, manifest_meta);

    let directions_rel = format!("{folder_rel}/{DIRECTIONS_FILE}");
    let directions_doc: Option<DirectionsDocument> = read_json_optional(root, &directions_rel)?;

    let annotations_rel = format!("{folder_rel}/{ANNOTATIONS_FILE}");
    let mut annotations =
        read_json_optional::<PrototypeAnnotationsFile>(root, &annotations_rel)?.unwrap_or_default();
    sort_pins(&mut annotations.pins);

    let mut captured_files = Vec::new();
    let mut max_mtime_ms: i64 = 0;
    walk_set_files(
        root,
        folder_rel,
        "",
        0,
        &mut captured_files,
        &mut max_mtime_ms,
    )?;

    // Also include explicit captured_files entries from the manifest if they point to safe regular files not yet walked.
    let mut seen_paths: BTreeSet<String> = captured_files.iter().map(|f| f.path.clone()).collect();
    for explicit in &meta.captured_files {
        let rel = validate_prototype_rel_path(explicit)?;
        if seen_paths.contains(&rel) {
            continue;
        }
        let ws_rel = format!("{folder_rel}/{rel}");
        if let Some(located) = root
            .locate(&ws_rel)
            .map_err(|err| io_err_str(&ws_rel, err))?
            && let Some(opened) = root
                .open_file(&[], &located)
                .map_err(|err| map_containment(&ws_rel, err))?
        {
            seen_paths.insert(rel.clone());
            captured_files.push(CapturedFileRecord {
                kind: classify_file(&rel),
                path: rel,
                workspace_path: ws_rel,
                size_bytes: opened.metadata.len(),
            });
        }
    }
    captured_files.sort_by(|a, b| a.path.cmp(&b.path));

    let has_merge_plan = captured_files
        .iter()
        .any(|file| file.path == MERGE_PLAN_FILE);

    let directions = build_directions(&meta, directions_doc, &captured_files)?;

    let mut direction_html = BTreeMap::new();
    if include_html {
        for direction in &directions {
            let rel = format!("{folder_rel}/{}", direction.file);
            if let Some(html) = read_utf8_bounded_optional(root, &rel, MAX_HTML_BYTES)? {
                direction_html.insert(direction.letter.clone(), html);
            }
        }
    }

    let created_at_ms = meta.created_at_ms.unwrap_or(max_mtime_ms);
    let updated_at_ms = meta
        .updated_at_ms
        .unwrap_or(0)
        .max(annotations.updated_at_ms)
        .max(max_mtime_ms)
        .max(created_at_ms);

    let title = meta
        .title
        .as_deref()
        .and_then(clean_opt)
        .or_else(|| meta.prompt.as_deref().and_then(title_from_prompt))
        .unwrap_or_else(|| id.to_owned());

    let main_direction = meta
        .main_direction
        .as_deref()
        .and_then(clean_opt)
        .map(|s| normalize_letter(&s))
        .or_else(|| {
            directions
                .iter()
                .find(|dir| dir.is_main)
                .or_else(|| directions.first())
                .map(|dir| dir.letter.clone())
        });

    Ok(Some(PrototypeSetRecord {
        id: meta
            .request_id
            .as_deref()
            .and_then(clean_opt)
            .filter(|rid| validate_request_id(rid).is_ok())
            .unwrap_or_else(|| id.to_owned()),
        folder: folder_rel.to_owned(),
        title,
        prompt: meta.prompt.as_deref().and_then(clean_opt),
        agent: meta.agent.as_deref().and_then(clean_opt),
        session_id: meta.session_id.as_deref().and_then(clean_opt),
        project_id: meta.project_id.as_deref().and_then(clean_opt),
        project_name: meta.project_name.as_deref().and_then(clean_opt),
        main_direction,
        directions,
        captured_files,
        pins: annotations.pins,
        has_merge_plan,
        archived: meta.archived,
        design_system_mode: meta.design_system_mode.as_deref().and_then(clean_opt),
        design_system_version: meta.design_system_version,
        created_at_ms,
        updated_at_ms,
        direction_html,
    }))
}

fn merge_manifests(
    primary: Option<PrototypeRequestManifest>,
    secondary: Option<PrototypeRequestManifest>,
) -> PrototypeRequestManifest {
    match (primary, secondary) {
        (Some(mut a), Some(b)) => {
            if a.request_id.is_none() {
                a.request_id = b.request_id;
            }
            if a.title.is_none() {
                a.title = b.title;
            }
            if a.prompt.is_none() {
                a.prompt = b.prompt;
            }
            if a.agent.is_none() {
                a.agent = b.agent;
            }
            if a.session_id.is_none() {
                a.session_id = b.session_id;
            }
            if a.project_id.is_none() {
                a.project_id = b.project_id;
            }
            if a.project_name.is_none() {
                a.project_name = b.project_name;
            }
            if a.workspace_id.is_none() {
                a.workspace_id = b.workspace_id;
            }
            if a.count.is_none() {
                a.count = b.count;
            }
            if a.created_at_ms.is_none() {
                a.created_at_ms = b.created_at_ms;
            }
            if a.updated_at_ms.is_none() {
                a.updated_at_ms = b.updated_at_ms;
            }
            if a.design_system_mode.is_none() {
                a.design_system_mode = b.design_system_mode;
            }
            if a.design_system_version.is_none() {
                a.design_system_version = b.design_system_version;
            }
            a.archived = a.archived || b.archived;
            if a.main_direction.is_none() {
                a.main_direction = b.main_direction;
            }
            if a.starred_directions.is_empty() {
                a.starred_directions = b.starred_directions;
            }
            if a.directions.is_empty() {
                a.directions = b.directions;
            }
            if a.captured_files.is_empty() {
                a.captured_files = b.captured_files;
            }
            a
        }
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => PrototypeRequestManifest::default(),
    }
}

fn build_directions(
    meta: &PrototypeRequestManifest,
    directions_doc: Option<DirectionsDocument>,
    captured_files: &[CapturedFileRecord],
) -> Result<Vec<DirectionRecord>, PrototypeContractError> {
    #[derive(Default)]
    struct Acc {
        name: Option<String>,
        tradeoff: Option<String>,
        versions: BTreeMap<u32, (String, u64)>,
        explicit_file: Option<String>,
    }

    let mut by_letter: BTreeMap<String, Acc> = BTreeMap::new();
    let file_sizes: BTreeMap<&str, u64> = captured_files
        .iter()
        .map(|f| (f.path.as_str(), f.size_bytes))
        .collect();

    for file in captured_files {
        if !file.path.contains('/')
            && let Some((letter, version)) = parse_direction_filename(&file.path)
        {
            by_letter
                .entry(letter)
                .or_default()
                .versions
                .insert(version, (file.path.clone(), file.size_bytes));
        }
    }

    let mut apply_entry = |entry: ManifestDirectionEntry| -> Result<(), PrototypeContractError> {
        let letter_trimmed = entry.letter.trim();
        if letter_trimmed.is_empty() {
            return Ok(());
        }
        let letter = normalize_letter(letter_trimmed);
        let acc = by_letter.entry(letter).or_default();
        if let Some(name) = entry.name.as_deref().and_then(clean_opt) {
            acc.name = Some(name);
        }
        if let Some(tradeoff) = entry.tradeoff.as_deref().and_then(clean_opt) {
            acc.tradeoff = Some(tradeoff);
        }
        if let Some(file) = entry.file.as_deref().and_then(clean_opt) {
            let valid = validate_prototype_rel_path(&file)?;
            acc.explicit_file = Some(valid);
        }
        Ok(())
    };

    for entry in meta.directions.iter().cloned() {
        apply_entry(entry)?;
    }
    if let Some(doc) = directions_doc {
        match doc {
            DirectionsDocument::List(entries)
            | DirectionsDocument::Wrapped {
                directions: entries,
            } => {
                for entry in entries {
                    apply_entry(entry)?;
                }
            }
            DirectionsDocument::Map(map) => {
                for (letter, info) in map {
                    apply_entry(ManifestDirectionEntry {
                        letter,
                        name: info.name,
                        tradeoff: info.tradeoff,
                        file: info.file,
                    })?;
                }
            }
        }
    }

    let starred: BTreeSet<String> = meta
        .starred_directions
        .iter()
        .map(|s| normalize_letter(s))
        .collect();
    let main_letter = meta
        .main_direction
        .as_deref()
        .and_then(clean_opt)
        .map(|s| normalize_letter(&s));

    let mut out = Vec::new();
    for (letter, mut acc) in by_letter {
        if acc.versions.is_empty()
            && let Some(ref explicit) = acc.explicit_file
            && let Some(&size) = file_sizes.get(explicit.as_str())
        {
            acc.versions.insert(1, (explicit.clone(), size));
        }
        if acc.versions.is_empty() && acc.explicit_file.is_none() {
            continue;
        }
        let versions: Vec<DirectionVersionRecord> = acc
            .versions
            .into_iter()
            .map(|(version, (file, size_bytes))| DirectionVersionRecord {
                version,
                file,
                size_bytes,
            })
            .collect();
        let (latest_version, file) = versions
            .last()
            .map(|v| (v.version, v.file.clone()))
            .unwrap_or_else(|| {
                (
                    1,
                    acc.explicit_file
                        .unwrap_or_else(|| format!("{letter}.html")),
                )
            });
        out.push(DirectionRecord {
            is_main: main_letter.as_deref() == Some(letter.as_str()),
            starred: starred.contains(&letter),
            letter,
            name: acc.name,
            tradeoff: acc.tradeoff,
            file,
            latest_version,
            versions,
        });
    }

    if !out.is_empty() && !out.iter().any(|d| d.is_main) {
        out[0].is_main = true;
    }

    Ok(out)
}

fn normalize_letter(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 1 && trimmed.chars().all(|c| c.is_ascii_alphabetic()) {
        trimmed.to_ascii_uppercase()
    } else {
        trimmed.to_owned()
    }
}

fn title_from_prompt(prompt: &str) -> Option<String> {
    let line = prompt.lines().find(|l| !l.trim().is_empty())?.trim();
    if line.is_empty() {
        return None;
    }
    let truncated: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        Some(format!("{truncated}..."))
    } else {
        Some(truncated)
    }
}

fn classify_file(rel: &str) -> PrototypeFileCategory {
    if rel == REQUEST_FILE || rel == MANIFEST_FILE {
        PrototypeFileCategory::Manifest
    } else if rel == DIRECTIONS_FILE {
        PrototypeFileCategory::Directions
    } else if rel == ANNOTATIONS_FILE {
        PrototypeFileCategory::Annotations
    } else if rel == MERGE_PLAN_FILE {
        PrototypeFileCategory::MergePlan
    } else if rel.ends_with(".html") || rel.ends_with(".htm") {
        PrototypeFileCategory::Html
    } else if rel.starts_with("attachments/")
        || rel.ends_with(".png")
        || rel.ends_with(".jpg")
        || rel.ends_with(".jpeg")
        || rel.ends_with(".webp")
    {
        PrototypeFileCategory::Attachment
    } else {
        PrototypeFileCategory::Other
    }
}

fn walk_set_files(
    root: &ContainedRoot,
    folder_rel: &str,
    prefix: &str,
    depth: usize,
    out: &mut Vec<CapturedFileRecord>,
    max_mtime_ms: &mut i64,
) -> Result<(), PrototypeContractError> {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_SET_FILES {
        return Ok(());
    }
    let dir_ws_rel = if prefix.is_empty() {
        folder_rel.to_owned()
    } else {
        format!("{folder_rel}/{prefix}")
    };
    let Some(pinned) = open_dir_if_exists(root, &dir_ws_rel)? else {
        return Ok(());
    };
    let mut entries = Vec::new();
    for item in pinned.items().map_err(|err| io_err_str(&dir_ws_rel, err))? {
        let Some(details) = pinned.describe(&item) else {
            continue;
        };
        if details.reparse_point {
            continue;
        }
        let Some(name) = item.name.to_str() else {
            continue;
        };
        if name == "." || name == ".." || name.eq_ignore_ascii_case(".git") {
            continue;
        }
        entries.push((name.to_owned(), details));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, details) in entries {
        if out.len() >= MAX_SET_FILES {
            break;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if let Some(mtime) = details.modified_ms {
            *max_mtime_ms = (*max_mtime_ms).max(mtime);
        }
        match details.kind {
            EntryKind::File => {
                if validate_prototype_rel_path(&rel).is_err() {
                    continue;
                }
                let ws_rel = format!("{folder_rel}/{rel}");
                let Some(located) = root
                    .locate(&ws_rel)
                    .map_err(|err| io_err_str(&ws_rel, err))?
                else {
                    continue;
                };
                if root
                    .open_file(&[], &located)
                    .map_err(|err| map_containment(&ws_rel, err))?
                    .is_some()
                {
                    out.push(CapturedFileRecord {
                        kind: classify_file(&rel),
                        path: rel,
                        workspace_path: ws_rel,
                        size_bytes: details.size,
                    });
                }
            }
            EntryKind::Dir => {
                walk_set_files(root, folder_rel, &rel, depth + 1, out, max_mtime_ms)?;
            }
            EntryKind::Symlink | EntryKind::Other => {}
        }
    }
    Ok(())
}

fn open_dir_if_exists(
    root: &ContainedRoot,
    rel: &str,
) -> Result<Option<PinnedDir>, PrototypeContractError> {
    match root.open_dir_in_place(rel) {
        Ok(pinned) => Ok(pinned),
        Err(Containment::Refused(Refusal::NotDirectory)) => Ok(None),
        Err(err) => Err(map_containment(rel, err)),
    }
}

fn read_json_optional<T: for<'de> Deserialize<'de>>(
    root: &ContainedRoot,
    rel: &str,
) -> Result<Option<T>, PrototypeContractError> {
    let Some(text) = read_utf8_bounded_optional(root, rel, MAX_JSON_BYTES)? else {
        return Ok(None);
    };
    let parsed =
        serde_json::from_str(&text).map_err(|err| PrototypeContractError::InvalidManifest {
            path: rel.to_owned(),
            message: err.to_string(),
        })?;
    Ok(Some(parsed))
}

fn read_utf8_bounded_optional(
    root: &ContainedRoot,
    rel: &str,
    max_bytes: u64,
) -> Result<Option<String>, PrototypeContractError> {
    let Some(located) = root.locate(rel).map_err(|err| io_err_str(rel, err))? else {
        return Ok(None);
    };
    let Some(opened) = root
        .open_file(&[], &located)
        .map_err(|err| map_containment(rel, err))?
    else {
        return Ok(None);
    };
    if opened.metadata.len() > max_bytes {
        return Err(PrototypeContractError::InvalidManifest {
            path: rel.to_owned(),
            message: format!("file exceeds {max_bytes} byte limit"),
        });
    }
    let file = &opened.file;
    let bounded = read_bounded(file, max_bytes, || file.metadata().map(|m| m.len()))
        .map_err(|err| io_err_str(rel, err))?;
    let bytes = match bounded {
        Bounded::Bytes(bytes) => bytes,
        Bounded::TooLarge { .. } => {
            return Err(PrototypeContractError::InvalidManifest {
                path: rel.to_owned(),
                message: format!("file exceeds {max_bytes} byte limit"),
            });
        }
    };
    let text = String::from_utf8(bytes).map_err(|err| PrototypeContractError::InvalidManifest {
        path: rel.to_owned(),
        message: format!("file is not valid UTF-8: {err}"),
    })?;
    Ok(Some(text))
}

fn sort_sets(sets: &mut [PrototypeSetRecord]) {
    sets.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
            .then_with(|| a.folder.cmp(&b.folder))
    });
}

fn sort_pins(pins: &mut [PrototypePinRecord]) {
    pins.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn map_containment(path: &str, err: Containment) -> PrototypeContractError {
    match err {
        Containment::Refused(Refusal::Outside) => PrototypeContractError::OutsideWorkspace {
            path: path.to_owned(),
        },
        Containment::Refused(Refusal::GitFolder) => PrototypeContractError::GitFolder {
            path: path.to_owned(),
        },
        Containment::Refused(Refusal::Directory | Refusal::NotDirectory | Refusal::NotRegular) => {
            PrototypeContractError::InvalidPath {
                path: path.to_owned(),
                reason: "unexpected entry type".to_owned(),
            }
        }
        Containment::Unreadable(source) => io_err_str(path, source),
    }
}

fn io_err(path: &Path, err: std::io::Error) -> PrototypeContractError {
    PrototypeContractError::Io {
        path: path.display().to_string(),
        message: err.to_string(),
    }
}

fn io_err_str(path: &str, err: std::io::Error) -> PrototypeContractError {
    PrototypeContractError::Io {
        path: path.to_owned(),
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(path, contents).expect("write test file");
    }

    #[test]
    fn validates_request_ids_and_prototype_paths_strictly() {
        assert!(validate_request_id("20261028-201500-k3f9q2").is_ok());
        assert!(validate_request_id("req_1").is_ok());
        for bad in ["", " ", ".", "..", ".git", "a/b", r"a\b", "C:foo", "a\0b"] {
            assert!(validate_request_id(bad).is_err(), "{bad:?}");
        }

        assert_eq!(validate_prototype_rel_path("A.html").unwrap(), "A.html");
        assert_eq!(
            validate_prototype_rel_path("attachments/note-1.png").unwrap(),
            "attachments/note-1.png"
        );
        for bad in [
            "",
            "./A.html",
            "a/./b.html",
            "../secret.html",
            "a/../b.html",
            ".git/config",
            "sub/.GIT/HEAD",
            "/etc/passwd",
            r"a\b.html",
            "C:/x.html",
            "a\0b",
        ] {
            assert!(validate_prototype_rel_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn parses_direction_and_version_filenames() {
        assert_eq!(
            parse_direction_filename("A.html"),
            Some(("A".to_owned(), 1))
        );
        assert_eq!(
            parse_direction_filename("Z.html"),
            Some(("Z".to_owned(), 1))
        );
        assert_eq!(
            parse_direction_filename("B-v2.html"),
            Some(("B".to_owned(), 2))
        );
        assert_eq!(
            parse_direction_filename("B-v12.html"),
            Some(("B".to_owned(), 12))
        );
        for non_direction in [
            "a.html",
            "AB.html",
            "A-v1.html",
            "A-v02.html",
            "A-v0.html",
            "A.htm",
            "index.html",
        ] {
            assert_eq!(
                parse_direction_filename(non_direction),
                None,
                "{non_direction}"
            );
        }
    }

    #[test]
    fn scans_and_reads_prototype_sets_deterministically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();

        // Non-prototype folder under prototypes/ without request.json or manifest.json is ignored.
        write_file(&root.join("prototypes/scratch/notes.txt"), "ignore me");

        let set_old = root.join("prototypes/20261028-100000-aaaaaa");
        write_file(
            &set_old.join("request.json"),
            &json!({
                "title": "Settings Audit",
                "prompt": "Design a settings page",
                "agent": "codex",
                "chat": "sess-1",
                "created_at_ms": 1000,
                "main_direction": "b",
                "starred_directions": ["A", "b"],
            })
            .to_string(),
        );
        write_file(
            &set_old.join("directions.json"),
            &json!({
                "A": { "name": "Compact Cards", "tradeoff": "Dense scan, less whitespace" },
                "B": { "name": "Sidebar Split", "tradeoff": "Familiar navigation, wider frame" }
            })
            .to_string(),
        );
        write_file(&set_old.join("A.html"), "<html>A1</html>");
        write_file(&set_old.join("B.html"), "<html>B1</html>");
        write_file(&set_old.join("B-v2.html"), "<html>B2</html>");

        let set_new = root.join("visuals/prototypes/20261029-120000-bbbbbb");
        write_file(
            &set_new.join("manifest.json"),
            &json!({
                "prompt": "Create a sleek onboarding flow\nwith two steps",
                "agent": "claude",
                "created_at_ms": 2000,
                "design_system_mode": "use",
                "design_system_version": 3
            })
            .to_string(),
        );
        write_file(&set_new.join("A.html"), "<html>New A</html>");

        let scan = scan_workspace_prototypes(root).expect("scan");
        assert!(!scan.truncated);
        assert_eq!(scan.sets.len(), 2);
        // Deterministic newest-first ordering.
        assert_eq!(scan.sets[0].id, "20261029-120000-bbbbbb");
        assert_eq!(scan.sets[0].title, "Create a sleek onboarding flow");
        assert_eq!(scan.sets[0].design_system_mode.as_deref(), Some("use"));
        assert_eq!(scan.sets[0].design_system_version, Some(3));

        let old = &scan.sets[1];
        assert_eq!(old.id, "20261028-100000-aaaaaa");
        assert_eq!(old.agent.as_deref(), Some("codex"));
        assert_eq!(old.session_id.as_deref(), Some("sess-1"));
        assert_eq!(old.main_direction.as_deref(), Some("B"));
        assert_eq!(old.directions.len(), 2);
        assert_eq!(old.directions[0].letter, "A");
        assert_eq!(old.directions[0].name.as_deref(), Some("Compact Cards"));
        assert!(old.directions[0].starred);
        assert!(!old.directions[0].is_main);

        assert_eq!(old.directions[1].letter, "B");
        assert_eq!(old.directions[1].latest_version, 2);
        assert_eq!(old.directions[1].file, "B-v2.html");
        assert_eq!(old.directions[1].versions.len(), 2);
        assert!(old.directions[1].is_main);

        let full = read_prototype_set(root, "20261028-100000-aaaaaa", true).expect("read set");
        assert_eq!(
            full.direction_html.get("B").map(String::as_str),
            Some("<html>B2</html>")
        );
        assert_eq!(
            full.captured_files
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "A.html",
                "B-v2.html",
                "B.html",
                "directions.json",
                "request.json"
            ]
        );
    }

    #[test]
    fn annotations_upsert_update_and_delete_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        let set_dir = root.join("prototypes/20261028-201500-k3f9q2");
        write_file(
            &set_dir.join("request.json"),
            &json!({ "title": "Landing", "agent": "claude" }).to_string(),
        );
        write_file(
            &set_dir.join("A.html"),
            "<html><button class='cta'>Go</button></html>",
        );

        // Create pin without explicit id -> gets pin-1.
        let mut edits = BTreeMap::new();
        edits.insert("fill".to_owned(), "#2563eb".to_owned());
        let created = annotate_prototype_set(
            root,
            AnnotateSetInput {
                id: "20261028-201500-k3f9q2".to_owned(),
                action: PinMutationKind::Upsert,
                pin_id: None,
                direction: Some("a".to_owned()),
                version: Some(1),
                selector: Some("button.cta".to_owned()),
                element_kind: Some("button".to_owned()),
                label: Some("Primary CTA".to_owned()),
                note: Some("Increase contrast".to_owned()),
                edits,
                replace_edits: false,
                viewport: Some("desktop".to_owned()),
                x: Some(0.45),
                y: Some(0.75),
                attachment: None,
                now_ms: 1_000,
            },
        )
        .expect("create pin");
        assert_eq!(created.pin.id, "pin-1");
        assert_eq!(created.pin.direction, "A");
        assert_eq!(created.pins.len(), 1);

        // Update existing pin by id -> preserves created_at_ms and merges edits.
        let mut patch = BTreeMap::new();
        patch.insert("radius".to_owned(), "8px".to_owned());
        let updated = annotate_prototype_set(
            root,
            AnnotateSetInput {
                id: "20261028-201500-k3f9q2".to_owned(),
                action: PinMutationKind::Upsert,
                pin_id: Some("pin-1".to_owned()),
                direction: Some("A".to_owned()),
                version: None,
                selector: Some("button.cta".to_owned()),
                element_kind: None,
                label: None,
                note: Some("Updated note".to_owned()),
                edits: patch,
                replace_edits: false,
                viewport: None,
                x: None,
                y: None,
                attachment: None,
                now_ms: 2_000,
            },
        )
        .expect("update pin");
        assert_eq!(updated.pin.created_at_ms, 1_000);
        assert_eq!(updated.pin.updated_at_ms, 2_000);
        assert_eq!(updated.pin.note.as_deref(), Some("Updated note"));
        assert_eq!(
            updated.pin.edits.get("fill").map(String::as_str),
            Some("#2563eb")
        );
        assert_eq!(
            updated.pin.edits.get("radius").map(String::as_str),
            Some("8px")
        );

        // Read back from disk and verify round-trip.
        let loaded = read_prototype_set(root, "20261028-201500-k3f9q2", false).expect("reload");
        assert_eq!(loaded.pins.len(), 1);
        assert_eq!(loaded.pins[0], updated.pin);

        // Delete pin and verify annotations.json is updated.
        let deleted = annotate_prototype_set(
            root,
            AnnotateSetInput {
                id: "20261028-201500-k3f9q2".to_owned(),
                action: PinMutationKind::Delete,
                pin_id: Some("pin-1".to_owned()),
                direction: None,
                version: None,
                selector: None,
                element_kind: None,
                label: None,
                note: None,
                edits: BTreeMap::new(),
                replace_edits: false,
                viewport: None,
                x: None,
                y: None,
                attachment: None,
                now_ms: 3_000,
            },
        )
        .expect("delete pin");
        assert_eq!(deleted.pin.id, "pin-1");
        assert!(deleted.pins.is_empty());

        let after = read_prototype_set(root, "20261028-201500-k3f9q2", false).expect("reload");
        assert!(after.pins.is_empty());
    }
}
