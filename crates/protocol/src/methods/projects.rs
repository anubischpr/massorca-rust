//! Project methods: registered repositories and folders.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize};

/// Params: [`ProjectAddParams`]. Result: [`Project`].
pub const ADD: &str = "project.add";
/// Params: none. Result: [`ProjectList`].
pub const LIST: &str = "project.list";
/// Params: [`ProjectRef`]. Result: [`Project`].
pub const SHOW: &str = "project.show";
/// Params: [`ProjectRemoveParams`]. Result: [`Project`].
pub const REMOVE: &str = "project.remove";
/// Params: [`ProjectInspectParams`]. Result: [`ProjectInspection`]. Read-only: what `project.add` would register.
pub const INSPECT: &str = "project.inspect";
/// Params: [`ProjectSetBaseParams`]. Result: [`Project`].
pub const SET_BASE: &str = "project.set_base";
/// Params: [`ProjectUpdateParams`]. Result: [`Project`]. Capability `project-update/1`.
pub const UPDATE: &str = "project.update";
/// Params: [`ProjectRef`]. Result: [`Project`]. Capability `project-init-git/1`: a folder project becomes a git project.
pub const INIT_GIT: &str = "project.init_git";
/// Params: [`ProjectCloneParams`]. Result: [`Project`]. Capability `project-clone/1` (decision 0201): clones a git URL
/// into a new folder on the host, then registers it as `project.add` does.
pub const CLONE: &str = "project.clone";
/// Params: [`ProjectRef`]. Result: [`ProjectGithubAccount`]. Capability `project-github-account/1` (decision 0262): the
/// GitHub CLI account a project's clone, git and `gh` operations use.
pub const GITHUB_ACCOUNT_GET: &str = "project.github_account.get";
/// Params: [`ProjectGithubAccountSetParams`]. Result: [`ProjectGithubAccount`]. Capability `project-github-account/1`
/// (decision 0262): sets or, with no account, clears the project's GitHub CLI account.
pub const GITHUB_ACCOUNT_SET: &str = "project.github_account.set";
/// Params: [`ProjectScriptsParams`]. Result: [`ProjectScripts`]. Capability `script-trust/1` (decision 0095).
pub const SCRIPTS: &str = "project.scripts";
/// Params: [`ProjectTrustScriptParams`]. Result: [`ProjectScript`]. Capability `script-trust/1` (decision 0095).
pub const TRUST_SCRIPT: &str = "project.trust_script";
/// Params: [`ProjectRef`]. Result: [`ProjectFolderList`].
pub const FOLDERS_LIST: &str = "project.folders.list";
/// Params: [`ProjectFolderAddParams`]. Result: [`ProjectFolder`].
pub const FOLDERS_ADD: &str = "project.folders.add";
/// Params: [`ProjectFolderRemoveParams`]. Result: [`ProjectFolderList`].
pub const FOLDERS_REMOVE: &str = "project.folders.remove";
/// Params: [`ProjectRef`]. Result: [`ProjectComponentOverrideList`].
pub const COMPONENTS_LIST: &str = "project.components.list";
/// Params: [`ProjectComponentSetParams`]. Result: [`ProjectComponentOverride`].
pub const COMPONENTS_SET: &str = "project.components.set";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKind {
    Git,
    Folder,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `project.add`. Unset options take the service's defaults.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectAddParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ProjectKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces_root: Option<String>,
    /// The icon to show. Unset, the service takes one from the repository's files when it has one (decision 0091).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
}

/// Params of `project.clone`. Unset options take the defaults `project.add` takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCloneParams {
    /// An https, http, ssh, git or file URL, an scp-like `user@host:path`, or a local path.
    pub url: String,
    /// The absolute folder to clone into: missing, or an empty folder.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspaces_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
    /// The host's `gh` account to clone with and to keep as the project's account (capability `project-github-account/1`,
    /// decision 0262). Unset, the clone uses whatever git and `gh` would use, and the project keeps no account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<GithubAccountRef>,
}

/// A GitHub CLI account on the host, by its host and login, as `marketplace.service.gh_accounts` lists it. Never a
/// token: the service asks the host's `gh` for one per invocation (decision 0262).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAccountRef {
    /// Such as `github.com`.
    pub host: String,
    pub login: String,
}

/// Result of `project.github_account.get` and `.set`: the project's id and its account, when it has one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGithubAccount {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<GithubAccountRef>,
}

/// Params of `project.github_account.set`. A missing or `null` account clears the project's account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGithubAccountSetParams {
    /// Selected as `project.show` selects: id, then exact name, then path.
    pub project: String,
    #[serde(default)]
    pub account: Option<GithubAccountRef>,
}

/// Selector for `project.show`: id, then exact name, then path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRef {
    pub project: String,
}

/// Params of `project.set_base`. A `None` base clears the project's base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectSetBaseParams {
    /// Selected as `project.show` selects: id, then exact name, then path.
    pub project: String,
    pub base: Option<String>,
}

/// Params of `project.update`. An absent `icon` keeps the icon, `null` clears it and an icon sets it. `refresh_icon` re-runs
/// icon detection instead (capability `project-icon-refresh/1`, decision 0182); a user-set icon is kept either way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectUpdateParams {
    /// Selected as `project.show` selects: id, then exact name, then path.
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_icon"
    )]
    pub icon: Option<Option<ProjectIcon>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh_icon: bool,
}

/// Params of `project.remove`. Selects by id, then exact name, then path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRemoveParams {
    pub project: String,
    /// Also forgets the project's workspace records. No file, folder, worktree or branch is touched.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forget_workspaces: bool,
}

/// Params of `project.inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInspectParams {
    pub path: String,
}

/// Result of `project.inspect`: what `project.add` without a kind would register for a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInspection {
    /// The path a project would be registered at: the repository's main worktree, or the folder itself.
    pub path: String,
    /// The kind `project.add` without a kind would register.
    pub kind: ProjectKind,
    /// The id of the project already registered at `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<String>,
}

/// Result of `project.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectList {
    pub projects: Vec<Project>,
}

/// A registered project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub kind: ProjectKind,
    pub path: String,
    pub name: String,
    pub workspaces_root: String,
    pub added_at_ms: i64,
    /// The base a new workspace starts from when it names none; absent when the project has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    /// The project's icon; absent when it has none (decision 0091).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<ProjectIcon>,
    /// The owner segment of the primary remote's repository (`origin`, else the first remote); absent for a
    /// folder project or a remote that does not parse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_owner: Option<String>,
}

/// A project's icon (decision 0091): a Lucide icon by name, one emoji, or an image.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProjectIcon {
    /// A Lucide icon by its name, drawn in `color`; absent is neutral.
    Lucide {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<IconColor>,
    },
    /// One emoji.
    Emoji { emoji: String },
    /// A PNG as a base64 data URI; a `file` icon may also be a WebP.
    Image {
        src: String,
        source: ProjectIconSource,
        /// `avatar` for the GitHub owner's avatar, which is a `file` icon too (decision 0182); absent otherwise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin: Option<IconOrigin>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// The colour of a Lucide icon: one of the six usage colours or the neutral one, by its token (never a status colour).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum IconColor {
    #[serde(rename = "usage-1")]
    Usage1,
    #[serde(rename = "usage-2")]
    Usage2,
    #[serde(rename = "usage-3")]
    Usage3,
    #[serde(rename = "usage-4")]
    Usage4,
    #[serde(rename = "usage-5")]
    Usage5,
    #[serde(rename = "usage-6")]
    Usage6,
    #[serde(rename = "neutral")]
    Neutral,
    /// A token from a newer peer that this build does not know; never sent by this build, refused by validation.
    #[serde(other)]
    Unknown,
}

impl IconColor {
    /// The colour a wire token names; `None` for a token this build does not know.
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "usage-1" => Some(Self::Usage1),
            "usage-2" => Some(Self::Usage2),
            "usage-3" => Some(Self::Usage3),
            "usage-4" => Some(Self::Usage4),
            "usage-5" => Some(Self::Usage5),
            "usage-6" => Some(Self::Usage6),
            "neutral" => Some(Self::Neutral),
            _ => None,
        }
    }

    /// The wire token of this colour.
    pub fn token(self) -> &'static str {
        match self {
            Self::Usage1 => "usage-1",
            Self::Usage2 => "usage-2",
            Self::Usage3 => "usage-3",
            Self::Usage4 => "usage-4",
            Self::Usage5 => "usage-5",
            Self::Usage6 => "usage-6",
            Self::Neutral => "neutral",
            Self::Unknown => "unknown",
        }
    }
}

/// Where an image icon came from: uploaded by its owner, or detected in the repository's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectIconSource {
    Upload,
    File,
    /// A source from a newer peer that this build does not know; never sent by this build, refused by validation.
    #[serde(other)]
    Unknown,
}

/// What a `file` image icon was taken from, beyond its source: the GitHub owner's avatar (decision 0182). Absent for an
/// icon detected in the repository's files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconOrigin {
    Avatar,
    /// An origin from a newer peer that this build does not know; never sent by this build, refused by validation.
    #[serde(other)]
    Unknown,
}

/// Largest image an icon carries, before base64 encoding.
pub const MAX_PROJECT_ICON_IMAGE_BYTES: usize = 256 * 1024;
/// Longest data URI an image icon may carry.
pub const MAX_PROJECT_ICON_DATA_URL_LENGTH: usize = 400 * 1024;
const MAX_LUCIDE_NAME_LENGTH: usize = 40;
const MAX_EMOJI_UTF16_UNITS: usize = 16;
const MAX_LABEL_CHARS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageFormat {
    Png,
    Webp,
}

impl ImageFormat {
    /// The format whose signature `bytes` starts with.
    fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(&b"WEBP"[..]) {
            Some(Self::Webp)
        } else {
            None
        }
    }

    fn data_url_prefix(self) -> &'static str {
        match self {
            Self::Png => "data:image/png;base64,",
            Self::Webp => "data:image/webp;base64,",
        }
    }
}

impl ProjectIcon {
    /// The icon with its text trimmed and its label capped, or why it is not a valid icon.
    pub fn normalized(self) -> Result<Self, String> {
        match self {
            Self::Lucide { name, color } => {
                let name = name.trim().to_owned();
                if !is_lucide_name(&name) {
                    Err(format!(
                        "a Lucide icon name is letters and digits, starting with a letter, at most {MAX_LUCIDE_NAME_LENGTH} characters"
                    ))
                } else if color == Some(IconColor::Unknown) {
                    Err("a Lucide icon colour is usage-1 to usage-6 or neutral".to_owned())
                } else {
                    Ok(Self::Lucide { name, color })
                }
            }
            Self::Emoji { emoji } => {
                let emoji = emoji.trim().to_owned();
                if emoji.is_empty() || emoji.encode_utf16().count() > MAX_EMOJI_UTF16_UNITS {
                    Err(format!(
                        "an emoji icon is 1 to {MAX_EMOJI_UTF16_UNITS} UTF-16 units"
                    ))
                } else {
                    Ok(Self::Emoji { emoji })
                }
            }
            Self::Image {
                src,
                source,
                origin,
                label,
            } => {
                let src = src.trim().to_owned();
                check_image_src(&src, source)?;
                check_image_origin(source, origin)?;
                Ok(Self::Image {
                    src,
                    source,
                    origin,
                    label: clean_label(label),
                })
            }
        }
    }

    /// An image icon from the bytes of a PNG, or of a WebP for a `file` icon, within the size limit.
    pub fn image_from_bytes(
        source: ProjectIconSource,
        bytes: &[u8],
        label: Option<String>,
    ) -> Result<Self, String> {
        let src = image_data_uri(source, bytes)?;
        Ok(Self::Image {
            src,
            source,
            origin: None,
            label: clean_label(label),
        })
    }

    /// The GitHub owner's avatar as a `file` icon with origin `avatar`, from the bytes of a PNG or WebP (decision 0182).
    pub fn avatar_from_bytes(bytes: &[u8], label: Option<String>) -> Result<Self, String> {
        let src = image_data_uri(ProjectIconSource::File, bytes)?;
        Ok(Self::Image {
            src,
            source: ProjectIconSource::File,
            origin: Some(IconOrigin::Avatar),
            label: clean_label(label),
        })
    }

    /// Whether the icon was detected rather than set by its owner: a `file` icon, which an avatar is too. Only these a
    /// refresh replaces.
    pub fn is_detected(&self) -> bool {
        matches!(
            self,
            Self::Image {
                source: ProjectIconSource::File,
                ..
            }
        )
    }

    /// The JSON a project row keeps for this icon.
    pub fn to_stored(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// The icon a project row's stored JSON holds; `None` for text this build cannot read.
    pub fn from_stored(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// Reads `null` as a present, empty icon; an absent field is `default`, so it stays `None`.
fn present_icon<'de, D>(deserializer: D) -> Result<Option<Option<ProjectIcon>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<ProjectIcon>::deserialize(deserializer).map(Some)
}

fn is_lucide_name(name: &str) -> bool {
    name.len() <= MAX_LUCIDE_NAME_LENGTH
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric())
}

fn clean_label(label: Option<String>) -> Option<String> {
    label
        .map(|text| {
            text.trim()
                .chars()
                .take(MAX_LABEL_CHARS)
                .collect::<String>()
        })
        .filter(|text| !text.is_empty())
}

/// The base64 data URI of PNG or WebP `bytes` for an image icon of `source`, within the size limit.
fn image_data_uri(source: ProjectIconSource, bytes: &[u8]) -> Result<String, String> {
    let format = ImageFormat::sniff(bytes)
        .ok_or_else(|| "the file is not a PNG or WebP image".to_owned())?;
    if source == ProjectIconSource::Upload && format != ImageFormat::Png {
        return Err("an uploaded icon must be a PNG".to_owned());
    }
    if bytes.len() > MAX_PROJECT_ICON_IMAGE_BYTES {
        return Err("the image is larger than 256 KiB".to_owned());
    }
    Ok(format!(
        "{}{}",
        format.data_url_prefix(),
        STANDARD.encode(bytes)
    ))
}

/// An avatar origin is only ever a `file` icon, and an origin this build does not know is refused.
fn check_image_origin(source: ProjectIconSource, origin: Option<IconOrigin>) -> Result<(), String> {
    match origin {
        None => Ok(()),
        Some(IconOrigin::Avatar) if source == ProjectIconSource::File => Ok(()),
        Some(IconOrigin::Avatar) => Err("an avatar icon is a file icon".to_owned()),
        Some(IconOrigin::Unknown) => {
            Err("the icon's origin is not one this build knows".to_owned())
        }
    }
}

/// Checks that `src` is a base64 data URI of an image format `source` accepts, within the size limits.
fn check_image_src(src: &str, source: ProjectIconSource) -> Result<(), String> {
    if source == ProjectIconSource::Unknown {
        return Err("the image icon's source is not one this build knows".to_owned());
    }
    if src.len() > MAX_PROJECT_ICON_DATA_URL_LENGTH {
        return Err("the image icon is larger than 400 KiB as a data URI".to_owned());
    }
    let accepted: &[ImageFormat] = match source {
        ProjectIconSource::Upload => &[ImageFormat::Png],
        ProjectIconSource::File => &[ImageFormat::Png, ImageFormat::Webp],
        ProjectIconSource::Unknown => &[],
    };
    let (format, payload) = accepted
        .iter()
        .find_map(|format| {
            src.strip_prefix(format.data_url_prefix())
                .map(|payload| (*format, payload))
        })
        .ok_or_else(|| {
            "the image icon must be a base64 PNG data URI (a file icon may also be WebP)".to_owned()
        })?;
    let bytes = STANDARD
        .decode(payload)
        .map_err(|_| "the image icon's data is not base64".to_owned())?;
    if bytes.len() > MAX_PROJECT_ICON_IMAGE_BYTES {
        return Err("the image is larger than 256 KiB".to_owned());
    }
    if ImageFormat::sniff(&bytes) != Some(format) {
        return Err("the image icon's data is not the image format its prefix names".to_owned());
    }
    Ok(())
}

/// A `massorca.yaml` script kind that runs only once its owner trusts its content (decision 0095).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScriptKind {
    /// `scripts.setup`, run when a worktree workspace is created.
    Setup,
    /// `scripts.archive`, run before a worktree workspace is removed.
    Archive,
    /// A kind from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

impl ScriptKind {
    /// The key under `scripts:` in `massorca.yaml`, and the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Archive => "archive",
            Self::Unknown => "unknown",
        }
    }
}

/// Params of `project.scripts`. With `workspace`, the scripts are read from that workspace's folder, which holds the
/// copy a create of its branch runs, instead of the project's; only `setup` is read there, as removal reads `archive`
/// from the project's copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScriptsParams {
    pub project: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// Result of `project.scripts`: the scripts of the `massorca.yaml` at `source`, with their content hashes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScripts {
    /// The project's id.
    pub project: String,
    /// The `massorca.yaml` file that was read.
    pub source: String,
    /// One entry per kind the file defines; empty when it defines none.
    #[serde(default)]
    pub scripts: Vec<ProjectScript>,
}

/// One script and whether its exact content is trusted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectScript {
    pub kind: ScriptKind,
    /// The script as it would run.
    pub script: String,
    /// Lowercase hex SHA-256 of `script`.
    pub hash: String,
    /// The owner trusted this exact content.
    pub trusted: bool,
    /// The owner trusted another content of this kind: the script changed since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub changed: bool,
}

/// Params of `project.trust_script`. `hash` must be the hash of the script read now, so the owner trusts exactly the
/// content they were shown; `workspace` reads it as `project.scripts` does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTrustScriptParams {
    pub project: String,
    pub kind: ScriptKind,
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
}

/// An additional folder associated with a project, on this host or a paired host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolder {
    pub id: String,
    pub project_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub added_at_ms: i64,
}

/// Result of `project.folders.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolderList {
    pub project: String,
    #[serde(default)]
    pub folders: Vec<ProjectFolder>,
}

/// Params of `project.folders.add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolderAddParams {
    pub project: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Params of `project.folders.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFolderRemoveParams {
    pub project: String,
    pub folder_id: String,
}

/// Kind of Marketplace component that a project override may toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectComponentKind {
    Plugin,
    Mcp,
    Skill,
    Agent,
    /// A component kind from a newer peer that this build does not know.
    #[serde(other)]
    Unknown,
}

impl ProjectComponentKind {
    /// Wire and storage token for this component kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Mcp => "mcp",
            Self::Skill => "skill",
            Self::Agent => "agent",
            Self::Unknown => "unknown",
        }
    }

    /// Parses a stored wire token into a known kind, ignoring unknowns.
    #[must_use]
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "plugin" => Some(Self::Plugin),
            "mcp" => Some(Self::Mcp),
            "skill" => Some(Self::Skill),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// One per-project enable/disable override for a Marketplace component.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectComponentOverride {
    pub project_id: String,
    pub kind: ProjectComponentKind,
    pub component_id: String,
    pub enabled: bool,
    pub updated_at_ms: i64,
}

/// Result of `project.components.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectComponentOverrideList {
    pub project: String,
    #[serde(default)]
    pub overrides: Vec<ProjectComponentOverride>,
}

/// Params of `project.components.set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectComponentSetParams {
    pub project: String,
    pub kind: ProjectComponentKind,
    pub component_id: String,
    pub enabled: bool,
}
