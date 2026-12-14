//! Workspace methods: worktrees and folders created for a project.

use serde::{Deserialize, Serialize};

use crate::methods::agents::AgentSession;

/// Params: [`WorkspaceCreateParams`]. Result: [`Workspace`].
pub const CREATE: &str = "workspace.create";
/// Params: [`WorkspaceListParams`]. Result: [`WorkspaceList`].
pub const LIST: &str = "workspace.list";
/// Params: [`WorkspaceRef`]. Result: [`Workspace`].
pub const SHOW: &str = "workspace.show";
/// Params: [`WorkspaceCurrentParams`]. Result: [`Workspace`].
pub const CURRENT: &str = "workspace.current";
/// Params: [`WorkspaceRemoveParams`]. Result: [`WorkspaceRemoved`].
pub const REMOVE: &str = "workspace.remove";
/// Params: [`WorkspaceUpdateParams`]. Result: [`Workspace`].
pub const UPDATE: &str = "workspace.update";
/// Params: [`WorkspaceRef`]. Result: [`WorkspaceCheck`].
pub const CHECK: &str = "workspace.check";
/// Params: [`WorkspaceRenameParams`]. Result: [`Workspace`].
pub const RENAME: &str = "workspace.rename";
/// Params: [`WorkspaceRef`]. Result: [`WorkspaceRunsStopped`].
pub const STOP_RUNS: &str = "workspace.stop_runs";
/// Params: [`WorkspaceRef`]. Result: [`Workspace`]. Capability `workspace-archive/1` (decision 0187).
pub const ARCHIVE: &str = "workspace.archive";
/// Params: [`WorkspaceRef`]. Result: [`Workspace`]. Capability `workspace-archive/1` (decision 0187).
pub const UNARCHIVE: &str = "workspace.unarchive";
/// Params: [`WorkspaceRef`]. Result: [`Workspace`]. Capability `workspace-pin/1` (decision 0187).
pub const PIN: &str = "workspace.pin";
/// Params: [`WorkspaceRef`]. Result: [`Workspace`]. Capability `workspace-pin/1` (decision 0187).
pub const UNPIN: &str = "workspace.unpin";
/// Params: [`WorkspaceSetParentParams`]. Result: [`Workspace`]. Capability `workspace-lineage/1` (decision 0202).
pub const SET_PARENT: &str = "workspace.set_parent";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    Worktree,
    Folder,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceState {
    Ready,
    Removing,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `workspace.create`. A blank or omitted `name` asks the service for a generated one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCreateParams {
    pub project: String,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub existing_branch: bool,
    /// Fetches the base's branch first; a failed fetch creates from the local copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refresh_base: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Does not run the project's setup script in the new worktree (decision 0086).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_setup: bool,
    /// A taken typed name, branch or folder moves on to `name-2` .. `name-100` instead of being refused; the result
    /// carries the name used. Only for a service-derived branch and folder (`workspace-unique-name/1`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unique_name: bool,
    /// The client derived `name` itself (from a prompt, say), so `workspace.rename` may replace it later. Ignored with
    /// `branch` or `existing_branch`, whose branch is the person's (`workspace-rename/1`, decision 0111).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_generated: bool,
    /// The project's own checkout is the workspace: no worktree and no branch is made, and removal only forgets the row
    /// (decision 0112, `workspace-in-place/1`). Takes none of `branch`, `base`, `existing_branch`, `refresh_base`, `path`,
    /// `unique_name` or `name_generated`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_place: bool,
    /// An agent to start in the new workspace once it exists, in the same call (capability `workspace-startup-agent/1`,
    /// decision 0175). Absent creates the workspace alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_agent: Option<WorkspaceStartupAgent>,
}

/// The agent a `workspace.create` starts in the workspace it makes (decision 0175). The options are those of
/// `agent.start`, which takes the new workspace as its `workspace`. A start that fails never fails the create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceStartupAgent {
    /// The agent kind, for example `claude`.
    pub kind: String,
    /// The first prompt, at most 128 KiB (`MAX_PROMPT_BYTES`) and without NUL, as `agent.start` takes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Starts the run as a structured chat (`agent.chat.start`). A kind that cannot chat is not started; the workspace
    /// stays and no terminal starts instead.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat: bool,
    /// The account the run uses, instead of the project's choice or the kind's active account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The model, passed to the kind's model flag (`agent.start`'s `model`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// One of the kind's permission modes (`agent.start`'s `permission_mode`); the kind's default when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// The reasoning effort, passed to the kind's effort flag (`agent.start`'s `effort`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Fast mode for the start (`agent.start`'s `fast`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast: Option<bool>,
}

/// What a create's `startup_agent` did (decision 0175). The workspace exists in either case: a start that failed is
/// reported here with the protocol code it was refused with, and the workspace is never removed for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum StartupAgentOutcome {
    /// The agent runs in the new workspace as `session`.
    Started { session: Box<AgentSession> },
    /// The agent did not start, and the workspace exists without it. `code` is the refusal's protocol code, for example
    /// `agent.kind_not_found`, and `message` says what refused it.
    NotStarted { code: String, message: String },
    /// An outcome from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `workspace.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceListParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Lists the archived workspaces too (capability `workspace-archive/1`, decision 0187). Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_archived: bool,
    /// Lists only the children of this workspace: those whose parent it is (capability `workspace-lineage/1`, decision
    /// 0202). Id, name or path. Absent when not filtering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
}

/// How a parent link was made (decision 0202).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkOrigin {
    /// Set by a client with `workspace.set_parent`.
    Manual,
    /// Recorded by an orchestration run. This build does not write it yet.
    Orchestration,
    /// Recorded by a CLI call made from a terminal in another workspace. This build does not write it yet.
    Cli,
    /// A value from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// The parent of a workspace and how its link was made (decision 0202). Absent on a workspace with no parent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceParent {
    /// The parent's id. A removed parent clears its children's links, so this id always names a workspace.
    pub id: String,
    pub origin: LinkOrigin,
}

/// Params of `workspace.set_parent` (decision 0202): makes `parent` the parent of `workspace`, or clears the link with
/// `no_parent`. Send exactly one of `parent` and `no_parent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceSetParentParams {
    /// Id, name or path of the child workspace.
    pub workspace: String,
    /// Id, name or path of the parent workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Clears the link. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_parent: bool,
}

/// Result of `workspace.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceList {
    pub workspaces: Vec<Workspace>,
    /// Linked worktrees of a project that no workspace records, under its workspaces root or elsewhere.
    /// They are reported, never removed. Absent when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unregistered: Vec<UnregisteredWorktree>,
}

/// A linked worktree of a project with no workspace row: usually left by a create that stopped
/// after `worktree add`, or made outside Massorca.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnregisteredWorktree {
    pub project_id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Git's lock reason; `Some("")` when locked without one. Absent when unlocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// Git's prunable reason. Absent when git does not prune it. Git before 2.31 never prints one,
    /// so a folder that is gone is reported with git's wording for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prunable: Option<String>,
}

/// Selector for `workspace.show`: id, then exact name, then path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRef {
    pub workspace: String,
}

/// Result of `workspace.stop_runs`: the ids of the agent sessions and the terminals it asked to stop. Both lists are
/// empty when nothing was running.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkspaceRunsStopped {
    pub agents: Vec<String>,
    pub terminals: Vec<String>,
}

/// Params of `workspace.current`: the workspace whose path holds `path`, which must be absolute on the service's host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCurrentParams {
    pub path: String,
}

/// Params of `workspace.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRemoveParams {
    pub workspace: String,
    /// Discards uncommitted and untracked changes in a registered worktree.
    #[serde(default)]
    pub force: bool,
    /// Deletes ignored files in a registered worktree, which git would otherwise delete unseen.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discard_ignored: bool,
    /// Forgets a row whose directory git does not recognise as its worktree; the directory stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub forget_orphan: bool,
    /// Removes the workspaces of delegated children first, deepest first, each with the same checks and waivers
    /// (decision 0110). Without it a workspace with child workspaces is refused with `workspace.has_children`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_children: bool,
    /// Removes the worktree even when its archive script fails or times out (decision 0095).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_failed_archive: bool,
}

/// Result of `workspace.remove`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRemoved {
    pub workspace: Workspace,
    pub branch_deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_kept_reason: Option<String>,
    /// True when the directory still exists and was left in place: a folder, or a directory
    /// git does not register as a worktree. Absent (false) when the directory was removed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory_kept: bool,
    /// The delegated children's workspaces removed first under `with_children`, deepest first. Absent when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_children: Vec<WorkspaceRemoved>,
    /// What became of the project's archive script; absent when there is none or the workspace is a folder (0095).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<WorkspaceArchive>,
}

/// What a removal did with the project's archive script, which runs in the worktree before anything is stopped or
/// removed. A failure refuses the removal unless `allow_failed_archive` waives it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorkspaceArchive {
    /// The script ran in the service terminal `terminal` and exited 0.
    Succeeded { terminal: String },
    /// The script's content is not trusted, so it did not run; the removal went ahead.
    Untrusted { reason: String, hash: String },
    /// The script failed, and `allow_failed_archive` let the removal go ahead.
    Failed {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terminal: Option<String>,
    },
    /// An outcome from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// Params of `workspace.update`. A field left out keeps its value; an empty `comment` or `row_name` clears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceUpdateParams {
    /// Id, name or path.
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Manual one-line row name (capability `workspace-row-name/1`, decision 0230).
    /// `None` keeps it unchanged; `Some("")` or whitespace clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_name: Option<String>,
}

/// Params of `workspace.rename` (decision 0111): replaces a name the service chose, and its unpublished branch. The
/// folder keeps its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceRenameParams {
    /// Id, name or path.
    pub workspace: String,
    /// The new name, checked as a created name is; a taken one moves on to `name-2` .. `name-100`.
    pub name: String,
    /// Must be true: only a workspace whose `name_generated` holds is renamed.
    #[serde(default)]
    pub from_generated: bool,
    /// Refuses the rename with `workspace.branch_changed` unless the worktree is still on this branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_branch: Option<String>,
}

/// Result of `workspace.check`. `ok` holds only when every check passes; `reason` names the first that did not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCheck {
    pub id: String,
    pub name: String,
    pub kind: WorkspaceKind,
    pub path: String,
    /// Whether the folder is there.
    pub exists: bool,
    /// Whether the folder can be listed.
    pub readable: bool,
    /// Whether git lists the worktree. Absent for a folder, and when git could not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registered: Option<bool>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A workspace of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub project_id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_ref: Option<String>,
    pub created_branch: bool,
    pub state: WorkspaceState,
    pub missing: bool,
    pub created_at_ms: i64,
    /// Git's lock reason for the worktree; `Some("")` when locked without one. Absent when
    /// unlocked; create and remove results do not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<String>,
    /// Git's prunable reason for the worktree. Absent when git does not prune it, and always on
    /// Git before 2.31. `missing` is still answered by the directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prunable: Option<String>,
    /// Only in the reply of a create that asked for `refresh_base`: what the refresh did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_refresh: Option<BaseRefresh>,
    /// The owner's comment, set by `workspace.update`; absent when none is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Manual one-line row name, set by `workspace.update` (capability `workspace-row-name/1`, decision 0230); absent when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_name: Option<String>,
    /// Only in the reply of a create whose new worktree has a setup script: what became of it (decision 0086).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<WorkspaceSetup>,
    /// The service chose the name (decision 0111), so `workspace.rename` may replace it; a typed name is never renamed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub name_generated: bool,
    /// The project's own checkout, registered by `workspace.create` with `in_place` (decision 0112): removal only forgets it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub in_place: bool,
    /// Archived by `workspace.archive` (decision 0187): left out of `workspace.list` unless it asks for archived
    /// workspaces. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// Pinned by `workspace.pin` (decision 0187). Stored only: no listing is ordered by it. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// The parent workspace and how its link was made (capability `workspace-lineage/1`, decision 0202). Absent when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<WorkspaceParent>,
    /// Only in the reply of a create that named a `startup_agent`: whether the agent started (decision 0175).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_agent: Option<StartupAgentOutcome>,
}

/// What a create did with the project's setup script. A setup that cannot start never fails the create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum WorkspaceSetup {
    /// The script runs in the service terminal `terminal`, which every client can list and attach to.
    Started { terminal: String },
    /// The create asked for `no_setup`.
    Skipped,
    /// The script's content is not trusted, so it did not run (decision 0095). `hash` is what `project.trust_script`
    /// takes once the owner has read the script.
    Untrusted { reason: String, hash: String },
    /// The script could not be started; the workspace exists without it.
    Failed { reason: String },
    /// An outcome from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}

/// What a create's `refresh_base` did. A failed fetch never fails the create: it starts from the local copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum BaseRefresh {
    /// The base's remote-tracking branch was fetched; `moved` says whether it changed.
    Fetched { moved: bool },
    /// The base is a local branch, a tag or a commit: there was nothing to fetch.
    NotRemote,
    /// The fetch failed; the workspace starts from the local copy of the base.
    Failed { reason: String },
    /// An outcome from a newer peer that this build does not know; never sent by this build.
    #[serde(other)]
    Unknown,
}
