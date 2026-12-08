//! `file.list` and `file.read` (decision 0136): a workspace's files, read-only. Every path is spelled portably and the
//! location it resolves to, links and junctions followed, must stay inside the workspace root; the checks are
//! `massorca_core_files`, which `git.file_content` shares (decision 0103). Git worktrees and folder workspaces alike.
//! `file.read_recorded` (REM-27) serves an absolute path only when the chat's journal records it as written; only the
//! final component is checked, parent directories may be links.
//! `file.search` (decision 0185) walks the same way, one checked open per folder.

pub(super) mod commands;
mod search;

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use massorca_core_files::{
    Bounded, ContainedRoot, Containment, DirItem, EntryDetails, EntryKind, Located, PathRefusal,
    PinnedDir, Refusal, Spelling, is_absent, read_bounded, spell,
};
use massorca_core_store::now_ms;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_BROWSER_TABS_CHANGED, TOPIC_FILE_TABS_CHANGED,
};
use massorca_protocol::methods::files::{
    self, DEFAULT_LIST_LIMIT, DEFAULT_SEARCH_LIMIT, FileDiffTabParams, FileDiffTarget, FileEntry,
    FileKind, FileList, FileListParams, FileOpenParams, FileRead, FileReadParams,
    FileReadRecordedParams, FileSearch, FileSearchParams, FileTab, FileTabKind, FileTabsList,
    FileTabsParams, MAX_LIST_LIMIT, MAX_RANGE_BYTES, MAX_READ_BYTES, MAX_SEARCH_LIMIT,
    MAX_TABS_PER_WORKSPACE as MAX_FILE_TABS_PER_WORKSPACE, looks_binary,
};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceKind, WorkspaceState};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agents::{on_agents, require_admin_for_session};
use crate::features::workspace_domain::{self, shared};
use crate::owner::Owner;
use crate::permission::{Permission, require_run_scope};
use crate::registry::RegistrationHandle;

/// Reads, like `git.file_content`: a device with `read` may call them (decision 0136).
pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::FILES, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            files::LIST,
            capabilities::FILES,
            Permission::Read,
            list,
        )?,
        registries.methods.register(
            Owner::Core,
            files::READ,
            capabilities::FILES,
            Permission::Read,
            read,
        )?,
        registries
            .capabilities
            .register(capabilities::FILES_RECORDED, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            files::READ_RECORDED,
            capabilities::FILES_RECORDED,
            Permission::Read,
            read_recorded,
        )?,
        registries
            .capabilities
            .register(capabilities::FILE_SEARCH, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            files::SEARCH,
            capabilities::FILE_SEARCH,
            Permission::Read,
            search,
        )?,
        registries
            .capabilities
            .register(capabilities::FILE_TABS, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            files::OPEN,
            capabilities::FILE_TABS,
            Permission::Workspace,
            open_tab,
        )?,
        registries.methods.register(
            Owner::Core,
            files::DIFF,
            capabilities::FILE_TABS,
            Permission::Workspace,
            diff_tab,
        )?,
        registries.methods.register(
            Owner::Core,
            files::TABS,
            capabilities::FILE_TABS,
            Permission::Read,
            list_tabs,
        )?,
    ])
}

async fn list(ctx: RequestCtx, params: FileListParams) -> Result<FileList, ErrorBody> {
    let requested = params.path.unwrap_or_default();
    let spelled = spelled(&requested)?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_LIST_LIMIT)
        .clamp(1, MAX_LIST_LIMIT) as usize;
    let dir = workspace_dir(&ctx, params.workspace).await?;
    on_pool(move || {
        let (root, located) = locate(&dir, &spelled, &requested)?;
        let pinned = root
            .open_dir(&[], &located)
            .map_err(|error| containment_error(&requested, error))?;
        let items = pinned
            .items()
            .map_err(|source| containment_error(&requested, Containment::Unreadable(source)))?;
        Ok(listing(spelled, &pinned, items, limit))
    })
    .await
}

async fn read(ctx: RequestCtx, params: FileReadParams) -> Result<FileRead, ErrorBody> {
    let spelled = spelled(&params.path)?;
    let dir = workspace_dir(&ctx, params.workspace.clone()).await?;
    on_pool(move || {
        let requested = &params.path;
        let (root, located) = locate(&dir, &spelled, requested)?;
        let opened = root
            .open_file(&[], &located)
            .map_err(|error| containment_error(requested, error))?
            .ok_or_else(|| not_found(requested))?;
        let size = opened.metadata.len();
        let unreadable = |source| containment_error(requested, Containment::Unreadable(source));
        let (offset, bytes) = if params.is_range() {
            let offset = params.offset.unwrap_or(0);
            let length = params
                .length
                .unwrap_or(MAX_RANGE_BYTES)
                .min(MAX_RANGE_BYTES);
            let bytes = read_range(&opened.file, size, offset, length).map_err(unreadable)?;
            (offset, bytes)
        } else {
            if size > MAX_READ_BYTES {
                return Ok(too_large(spelled, size));
            }
            let file = &opened.file;
            match read_bounded(file, MAX_READ_BYTES, || file.metadata().map(|m| m.len()))
                .map_err(unreadable)?
            {
                Bounded::TooLarge { size } => return Ok(too_large(spelled, size)),
                Bounded::Bytes(bytes) => (0, bytes),
            }
        };
        Ok(FileRead {
            path: spelled,
            size: if params.is_range() {
                size
            } else {
                bytes.len() as u64
            },
            offset,
            binary: looks_binary(&bytes),
            content_base64: Some(STANDARD.encode(&bytes)),
            too_large: false,
        })
    })
    .await
}

/// `file.read_recorded` (REM-27): the file at an absolute path the chat's journal records as written by a file-writing
/// tool or a provider's diff. The journal is searched first; nothing else is ever opened.
async fn read_recorded(
    ctx: RequestCtx,
    params: FileReadRecordedParams,
) -> Result<FileRead, ErrorBody> {
    let path = recorded_spelling(&params.path)?;
    require_admin_for_session(&ctx, params.session.clone()).await?;
    let recorded = {
        let (session, path) = (params.session, path.clone());
        on_agents(&ctx, move |agents| {
            agents.chat_records_write(&session, &path)
        })
        .await?
    };
    if !recorded {
        return Err(ErrorBody::new(
            codes::FILE_NOT_RECORDED,
            format!("this chat's journal does not record `{path}` as written"),
        ));
    }
    on_pool(move || open_recorded(&path)).await
}

/// The path spelled as the journal must spell it: absolute and local. A relative, UNC or device path is refused.
fn recorded_spelling(path: &str) -> Result<String, ErrorBody> {
    if path.contains('\0') {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the path contains a NUL byte",
        ));
    }
    let unc_or_device = path.starts_with("\\\\") || path.starts_with("//");
    if unc_or_device || !std::path::Path::new(path).is_absolute() {
        return Err(ErrorBody::new(
            codes::FILE_PATH_REFUSED,
            format!("`{path}` is not an absolute local path"),
        ));
    }
    Ok(path.to_owned())
}

/// Reads the recorded file at `path` without following its final link and without blocking on a FIFO. Anything but a
/// regular file is refused, and a file over the whole-read budget is refused, not truncated.
fn open_recorded(path: &str) -> Result<FileRead, ErrorBody> {
    let link = std::fs::symlink_metadata(path).map_err(|source| recorded_error(path, source))?;
    if link.file_type().is_symlink() || is_reparse_point(&link) || !link.is_file() {
        return Err(not_a_file(path));
    }
    let file = open_no_follow(path).map_err(|source| recorded_error(path, source))?;
    let meta = file
        .metadata()
        .map_err(|source| recorded_error(path, source))?;
    if !meta.is_file() || is_reparse_point(&meta) {
        return Err(not_a_file(path));
    }
    if meta.len() > MAX_READ_BYTES {
        return Ok(too_large(path.to_owned(), meta.len()));
    }
    let bounded = read_bounded(&file, MAX_READ_BYTES, || file.metadata().map(|m| m.len()))
        .map_err(|source| recorded_error(path, source))?;
    Ok(match bounded {
        Bounded::TooLarge { size } => too_large(path.to_owned(), size),
        Bounded::Bytes(bytes) => FileRead {
            path: path.to_owned(),
            size: bytes.len() as u64,
            offset: 0,
            binary: looks_binary(&bytes),
            content_base64: Some(STANDARD.encode(&bytes)),
            too_large: false,
        },
    })
}

/// Opens `path` read-only. Unix: `O_NOFOLLOW` refuses a link at the final component and `O_NONBLOCK` keeps a FIFO from
/// waiting for a writer. Windows: `FILE_FLAG_OPEN_REPARSE_POINT` opens a link itself, which the caller then refuses.
fn open_no_follow(path: &str) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

/// Whether a file is a Windows reparse point (a symbolic link, a junction or another redirect).
#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

fn recorded_error(path: &str, source: std::io::Error) -> ErrorBody {
    if is_absent(&source) {
        return not_found(path);
    }
    ErrorBody::new(
        codes::FILE_UNREADABLE,
        format!("`{path}` could not be read: {}", source.kind()),
    )
}

fn not_a_file(path: &str) -> ErrorBody {
    ErrorBody::new(
        codes::FILE_NOT_A_FILE,
        format!("`{path}` is not a regular file"),
    )
}

/// `file.search` (decision 0185): the walk starts at the workspace root, opened as `file.list` opens a directory.
async fn search(ctx: RequestCtx, params: FileSearchParams) -> Result<FileSearch, ErrorBody> {
    let query = search::Query::new(&params.query).ok_or_else(|| {
        ErrorBody::new(codes::REQUEST_INVALID_PARAMS, "the search query is empty")
    })?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT) as usize;
    let dir = workspace_dir(&ctx, params.workspace).await?;
    on_pool(move || {
        let deadline = std::time::Instant::now() + search::SEARCH_TIME;
        let (root, located) = locate(&dir, "", "")?;
        let top = root
            .open_dir(&[], &located)
            .map_err(|error| containment_error("", error))?;
        Ok(search::run(
            &root,
            top,
            &query,
            limit,
            search::Budget::DEFAULT,
            deadline,
        ))
    })
    .await
}

/// The directory of the workspace `selector` names, a git worktree or a folder; one being removed or missing is refused.
async fn workspace_dir(ctx: &RequestCtx, selector: String) -> Result<PathBuf, ErrorBody> {
    let domain = shared(ctx);
    let workspace = workspace_domain::blocking(move || domain.show_workspace(&selector)).await?;
    if workspace.state == WorkspaceState::Removing {
        return Err(ErrorBody::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", workspace.name),
        ));
    }
    if workspace.missing {
        return Err(ErrorBody::new(
            codes::PATH_NOT_FOUND,
            format!("the directory of workspace `{}` is missing", workspace.name),
        ));
    }
    Ok(PathBuf::from(workspace.path))
}

/// The request's path spelled the same way on every host, or the refusal of a path that could leave the workspace.
fn spelled(path: &str) -> Result<String, ErrorBody> {
    spell(path, Spelling::Portable).map_err(|refusal| match refusal {
        PathRefusal::Nul => ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "the path contains a NUL byte",
        ),
        PathRefusal::Outside => outside(path),
        PathRefusal::GitPart => git_folder(path),
    })
}

/// The root, refusing git directories of any name, and the location `spelled` resolves to.
fn locate(
    dir: &std::path::Path,
    spelled: &str,
    requested: &str,
) -> Result<(ContainedRoot, Located), ErrorBody> {
    let root = ContainedRoot::new(dir)
        .map(ContainedRoot::refusing_git_dirs)
        .map_err(|source| {
            ErrorBody::new(
                codes::FILE_UNREADABLE,
                format!(
                    "the workspace directory could not be read: {}",
                    source.kind()
                ),
            )
        })?;
    let located = root
        .locate(spelled)
        .map_err(|source| containment_error(requested, Containment::Unreadable(source)))?
        .ok_or_else(|| not_found(requested))?;
    Ok((root, located))
}

/// Reads at most `length` bytes from `offset`; at or past the end of `size` there are none, and no seek is tried.
fn read_range(
    mut file: &std::fs::File,
    size: u64,
    offset: u64,
    length: u32,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    if offset >= size {
        return Ok(bytes);
    }
    file.seek(SeekFrom::Start(offset))?;
    file.take(u64::from(length)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn too_large(path: String, size: u64) -> FileRead {
    FileRead {
        path,
        size,
        offset: 0,
        content_base64: None,
        binary: false,
        too_large: true,
    }
}

/// The entries sorted by name, `.git` left out, cut at `limit`. Each is described through the pinned handle without
/// following a link.
fn listing(path: String, pinned: &PinnedDir, items: Vec<DirItem>, limit: usize) -> FileList {
    let mut named: Vec<(String, bool, DirItem)> = items
        .into_iter()
        .filter(|item| !item.name.eq_ignore_ascii_case(".git"))
        .map(|item| {
            let name = item.name.to_string_lossy().into_owned();
            let lossy = item.name.to_str().is_none();
            (name, lossy, item)
        })
        .collect();
    named.sort_by(|a, b| match a.0.cmp(&b.0) {
        Ordering::Equal => a.2.name.cmp(&b.2.name),
        other => other,
    });
    let truncated = named.len() > limit;
    named.truncate(limit);
    let entries = named
        .into_iter()
        .map(|(name, name_lossy, item)| describe(name, name_lossy, pinned.describe(&item)))
        .collect();
    FileList {
        path,
        entries,
        truncated,
    }
}

/// An entry whose details could not be read is listed as `other`, without them.
fn describe(name: String, name_lossy: bool, details: Option<EntryDetails>) -> FileEntry {
    let kind = kind_of(details);
    FileEntry {
        name,
        name_lossy,
        kind,
        size: details
            .filter(|_| kind == FileKind::File)
            .map(|details| details.size),
        modified_ms: details.and_then(|details| details.modified_ms),
    }
}

/// The kind of an entry as described without following a link; unreadable details are `other`.
fn kind_of(details: Option<EntryDetails>) -> FileKind {
    match details.map(|details| details.kind) {
        Some(EntryKind::File) => FileKind::File,
        Some(EntryKind::Dir) => FileKind::Dir,
        Some(EntryKind::Symlink) => FileKind::Symlink,
        Some(EntryKind::Other) | None => FileKind::Other,
    }
}

/// A containment refusal as the protocol reports it. Messages name the requested path, never a host path.
fn containment_error(path: &str, error: Containment) -> ErrorBody {
    match error {
        Containment::Refused(Refusal::Outside) => outside(path),
        Containment::Refused(Refusal::GitFolder) => git_folder(path),
        Containment::Refused(Refusal::Directory | Refusal::NotRegular) => ErrorBody::new(
            codes::FILE_NOT_A_FILE,
            format!("`{path}` is not a regular file"),
        ),
        Containment::Refused(Refusal::NotDirectory) => ErrorBody::new(
            codes::FILE_NOT_A_DIRECTORY,
            format!("`{path}` is not a directory"),
        ),
        Containment::Unreadable(source) if is_absent(&source) => not_found(path),
        Containment::Unreadable(source) => ErrorBody::new(
            codes::FILE_UNREADABLE,
            format!("`{path}` could not be read: {}", source.kind()),
        ),
    }
}

fn outside(path: &str) -> ErrorBody {
    ErrorBody::new(
        codes::FILE_OUTSIDE_WORKSPACE,
        format!("`{path}` is not a path inside the workspace"),
    )
}

fn git_folder(path: &str) -> ErrorBody {
    ErrorBody::new(
        codes::FILE_GIT_FOLDER,
        format!("`{path}` is inside git's own folder, not a workspace file"),
    )
}

fn not_found(path: &str) -> ErrorBody {
    ErrorBody::new(
        codes::FILE_NOT_FOUND,
        format!("nothing exists at `{path}` in the workspace"),
    )
}

async fn on_pool<T, F>(call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ErrorBody> + Send + 'static,
{
    tokio::task::spawn_blocking(call)
        .await
        .unwrap_or_else(|_| Err(ErrorBody::new(codes::INTERNAL, "the file task failed")))
}

/// In-memory per-workspace registry of opened file and diff tabs (`file-tabs/1`, decision 0254).
#[derive(Debug, Default)]
pub(crate) struct FileTabBook {
    next_id: AtomicU64,
    inner: Mutex<FileTabState>,
}

#[derive(Debug, Default)]
struct FileTabState {
    workspaces: BTreeMap<String, WorkspaceFileTabs>,
}

#[derive(Debug, Default)]
struct WorkspaceFileTabs {
    tabs: Vec<FileTab>,
    active_tab_id: Option<String>,
}

struct FileTabSpec<'a> {
    workspace_id: &'a str,
    kind: FileTabKind,
    path: &'a str,
    diff_target: Option<FileDiffTarget>,
    preview: bool,
    focus: bool,
    browser_link: Option<(String, String)>,
}

impl FileTabBook {
    fn next_tab_id(&self) -> String {
        let seq = self.next_id.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        format!("ftab-{seq}")
    }

    fn upsert(&self, spec: FileTabSpec<'_>) -> Result<FileTab, ErrorBody> {
        let FileTabSpec {
            workspace_id,
            kind,
            path,
            diff_target,
            preview,
            focus,
            browser_link,
        } = spec;
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = now_ms();
        let ws = guard.workspaces.entry(workspace_id.to_owned()).or_default();
        let existing_idx = ws.tabs.iter().position(|tab| {
            tab.kind == kind
                && tab.path == path
                && tab.preview == preview
                && tab.diff_target == diff_target
        });
        if let Some(idx) = existing_idx {
            let tab_id = ws.tabs[idx].id.clone();
            if focus {
                for other in &mut ws.tabs {
                    other.active = other.id == tab_id;
                }
                ws.active_tab_id = Some(tab_id);
            }
            let tab = &mut ws.tabs[idx];
            tab.focus = focus;
            tab.updated_at_ms = now;
            if let Some((btab_id, preview_url)) = browser_link {
                tab.browser_tab_id = Some(btab_id);
                tab.preview_url = Some(preview_url);
            }
            return Ok(tab.clone());
        }

        if ws.tabs.len() >= MAX_FILE_TABS_PER_WORKSPACE {
            return Err(ErrorBody::new(
                codes::REQUEST_INVALID_PARAMS,
                format!(
                    "workspace already has {MAX_FILE_TABS_PER_WORKSPACE} open file tabs; close one first"
                ),
            ));
        }
        let id = self.next_tab_id();
        if focus {
            for other in &mut ws.tabs {
                other.active = false;
            }
            ws.active_tab_id = Some(id.clone());
        }
        let (browser_tab_id, preview_url) = match browser_link {
            Some((btab_id, url)) => (Some(btab_id), Some(url)),
            None => (None, None),
        };
        let tab = FileTab {
            id,
            workspace_id: workspace_id.to_owned(),
            kind,
            path: path.to_owned(),
            title: file_title(path),
            preview,
            focus,
            active: focus,
            diff_target,
            browser_tab_id,
            preview_url,
            created_at_ms: now,
            updated_at_ms: now,
        };
        ws.tabs.push(tab.clone());
        Ok(tab)
    }

    fn list_workspace(&self, workspace_id: &str) -> FileTabsList {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.workspaces.get(workspace_id) {
            Some(ws) => FileTabsList {
                tabs: ws.tabs.clone(),
                active_tab_id: ws.active_tab_id.clone(),
            },
            None => FileTabsList::default(),
        }
    }

    fn list_all(&self) -> Vec<FileTab> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .workspaces
            .values()
            .flat_map(|ws| ws.tabs.iter().cloned())
            .collect()
    }

    /// Removes all file and diff tabs belonging to `workspace_id`. Returns `true` if any were removed.
    pub(crate) fn remove_workspace(&self, workspace_id: &str) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .workspaces
            .remove(workspace_id)
            .is_some_and(|ws| !ws.tabs.is_empty())
    }
}

async fn ready_workspace(ctx: &RequestCtx, selector: String) -> Result<Workspace, ErrorBody> {
    let domain = shared(ctx);
    let workspace = workspace_domain::blocking(move || domain.show_workspace(&selector)).await?;
    if workspace.state == WorkspaceState::Removing {
        return Err(ErrorBody::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", workspace.name),
        ));
    }
    if workspace.missing {
        return Err(ErrorBody::new(
            codes::PATH_NOT_FOUND,
            format!("the directory of workspace `{}` is missing", workspace.name),
        ));
    }
    Ok(workspace)
}

async fn open_tab(ctx: RequestCtx, params: FileOpenParams) -> Result<FileTab, ErrorBody> {
    let spelled = spelled(&params.path)?;
    if spelled.is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "a workspace-relative file path is required",
        ));
    }
    let workspace = ready_workspace(&ctx, params.workspace).await?;
    require_run_scope(
        &ctx.principal,
        files::OPEN,
        Some(&workspace.id),
        Some(&workspace.project_id),
    )?;
    let dir = PathBuf::from(&workspace.path);
    let requested = params.path;
    let verify_spelled = spelled.clone();
    let canonical = on_pool(move || {
        let (root, located) = locate(&dir, &verify_spelled, &requested)?;
        let _opened = root
            .open_file(&[], &located)
            .map_err(|error| containment_error(&requested, error))?
            .ok_or_else(|| not_found(&requested))?;
        let joined = dir.join(&verify_spelled);
        Ok(dunce::canonicalize(&joined).unwrap_or(joined))
    })
    .await?;

    let browser_link = if params.preview && is_html_path(&spelled) {
        let file_url = path_to_file_url(&canonical);
        let btab = ctx.state.browser_tabs.upsert_file_preview(
            &workspace.id,
            &spelled,
            &file_url,
            file_title(&spelled),
            params.focus,
        )?;
        ctx.state.events.publish(ChangeEvent {
            topic: TOPIC_BROWSER_TABS_CHANGED.to_owned(),
            id: workspace.id.clone(),
        });
        Some((btab.id, btab.url))
    } else {
        None
    };

    let tab = ctx.state.file_tabs.upsert(FileTabSpec {
        workspace_id: &workspace.id,
        kind: FileTabKind::File,
        path: &spelled,
        diff_target: None,
        preview: params.preview,
        focus: params.focus,
        browser_link,
    })?;
    ctx.state.events.publish(ChangeEvent {
        topic: TOPIC_FILE_TABS_CHANGED.to_owned(),
        id: workspace.id,
    });
    Ok(tab)
}

async fn diff_tab(ctx: RequestCtx, params: FileDiffTabParams) -> Result<FileTab, ErrorBody> {
    let spelled = spelled(&params.path)?;
    if spelled.is_empty() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "a workspace-relative file path is required",
        ));
    }
    let diff_target = validate_diff_target(&params)?;
    let workspace = ready_workspace(&ctx, params.workspace).await?;
    require_run_scope(
        &ctx.principal,
        files::DIFF,
        Some(&workspace.id),
        Some(&workspace.project_id),
    )?;
    if workspace.kind != WorkspaceKind::Worktree {
        return Err(ErrorBody::new(
            codes::GIT_NOT_A_REPOSITORY,
            format!(
                "workspace `{}` is a folder, not a git worktree",
                workspace.name
            ),
        ));
    }
    let tab = ctx.state.file_tabs.upsert(FileTabSpec {
        workspace_id: &workspace.id,
        kind: FileTabKind::Diff,
        path: &spelled,
        diff_target: Some(diff_target),
        preview: params.preview,
        focus: params.focus,
        browser_link: None,
    })?;
    ctx.state.events.publish(ChangeEvent {
        topic: TOPIC_FILE_TABS_CHANGED.to_owned(),
        id: workspace.id,
    });
    Ok(tab)
}

async fn list_tabs(ctx: RequestCtx, params: FileTabsParams) -> Result<FileTabsList, ErrorBody> {
    if let Some(selector) = params.workspace {
        let domain = shared(&ctx);
        let workspace =
            workspace_domain::blocking(move || domain.show_workspace(&selector)).await?;
        require_run_scope(
            &ctx.principal,
            files::TABS,
            Some(&workspace.id),
            Some(&workspace.project_id),
        )?;
        return Ok(ctx.state.file_tabs.list_workspace(&workspace.id));
    }
    let mut tabs = ctx.state.file_tabs.list_all();
    if ctx.principal.run().is_some() {
        let domain = shared(&ctx);
        let mut allowed_ws: HashMap<String, bool> = HashMap::new();
        let mut filtered = Vec::with_capacity(tabs.len());
        for tab in tabs {
            let ok = if let Some(&cached) = allowed_ws.get(&tab.workspace_id) {
                cached
            } else {
                let ws_id = tab.workspace_id.clone();
                let d = domain.clone();
                let project_id = workspace_domain::blocking(move || d.show_workspace(&ws_id))
                    .await
                    .ok()
                    .map(|ws| ws.project_id);
                let ok = require_run_scope(
                    &ctx.principal,
                    files::TABS,
                    Some(&tab.workspace_id),
                    project_id.as_deref(),
                )
                .is_ok();
                allowed_ws.insert(tab.workspace_id.clone(), ok);
                ok
            };
            if ok {
                filtered.push(tab);
            }
        }
        tabs = filtered;
    }
    Ok(FileTabsList {
        tabs,
        active_tab_id: None,
    })
}

fn validate_diff_target(params: &FileDiffTabParams) -> Result<FileDiffTarget, ErrorBody> {
    let modes =
        usize::from(params.staged) + usize::from(params.head) + usize::from(params.from.is_some());
    if modes > 1 {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "specify at most one of staged, head, or from",
        ));
    }
    if params.to.is_some() && params.from.is_none() {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "`to` requires `from`",
        ));
    }
    if let Some(from) = &params.from {
        let from = validate_revision(from, "from")?;
        let to = params
            .to
            .as_deref()
            .map(|value| validate_revision(value, "to"))
            .transpose()?;
        return Ok(FileDiffTarget::Range { from, to });
    }
    if params.staged {
        Ok(FileDiffTarget::Staged)
    } else if params.head {
        Ok(FileDiffTarget::Head)
    } else {
        Ok(FileDiffTarget::Unstaged)
    }
}

fn validate_revision(rev: &str, field: &str) -> Result<String, ErrorBody> {
    let trimmed = rev.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("invalid `{field}` revision"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn is_html_path(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm"))
}

fn file_title(path: &str) -> Option<String> {
    path.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn path_to_file_url(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut encoded = String::with_capacity(raw.len() + 8);
    encoded.push_str("file://");
    if !raw.starts_with('/') {
        encoded.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => {
                encoded.push('%');
                encoded.push_str(&format!("{byte:02X}"));
            }
        }
    }
    encoded
}

#[cfg(test)]
mod recorded_tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use massorca_protocol::codes;

    use super::*;

    /// Runs `open_recorded` on a helper thread, so a read that would block fails the test rather than hanging it.
    fn read_within(path: &str, limit: Duration) -> Result<FileRead, ErrorBody> {
        let (sender, receiver) = mpsc::channel();
        let path = path.to_owned();
        std::thread::spawn(move || {
            let _ = sender.send(open_recorded(&path));
        });
        receiver
            .recv_timeout(limit)
            .expect("the read returns; it does not block")
    }

    fn written(dir: &std::path::Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write the recorded file");
        path.display().to_string()
    }

    fn decoded(read: &FileRead) -> Vec<u8> {
        read.decoded().expect("the bytes are sent")
    }

    #[test]
    fn a_recorded_path_must_be_absolute_and_local() {
        for path in [
            "\\\\server\\share\\out.html",
            "\\\\?\\C:\\out\\out.html",
            "\\\\.\\pipe\\out",
            "//server/share/out.html",
            "out/report.html",
            "C:relative.html",
            "",
        ] {
            let error = recorded_spelling(path).expect_err(path);
            assert_eq!(error.code, codes::FILE_PATH_REFUSED, "{path}");
        }
        let local = std::env::temp_dir().join("report.html");
        let spelled = recorded_spelling(&local.display().to_string()).expect("an absolute path");
        assert_eq!(spelled, local.display().to_string());
    }

    #[test]
    fn a_path_with_a_nul_byte_is_invalid_params() {
        let error = recorded_spelling("/tmp/a\0b").expect_err("a NUL byte");
        assert_eq!(error.code, codes::REQUEST_INVALID_PARAMS);
    }

    #[test]
    fn a_recorded_regular_file_is_served_whole() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = written(dir.path(), "report.html", b"<h1>hi</h1>");
        let read = read_within(&path, Duration::from_secs(10)).expect("served");
        assert_eq!(read.path, path);
        assert_eq!(decoded(&read), b"<h1>hi</h1>");
        assert_eq!(read.size, 11);
        assert!(!read.binary && !read.too_large);
    }

    #[test]
    fn a_recorded_binary_file_is_reported_as_binary() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = written(dir.path(), "chart.png", &[0x89, b'P', 0, b'N']);
        let read = read_within(&path, Duration::from_secs(10)).expect("served");
        assert!(read.binary, "a NUL byte marks the file binary");
        assert_eq!(decoded(&read), [0x89, b'P', 0, b'N']);
    }

    #[test]
    fn an_oversize_recorded_file_is_refused_not_truncated() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let bytes = vec![b'a'; (MAX_READ_BYTES + 1) as usize];
        let path = written(dir.path(), "big.txt", &bytes);
        let read = read_within(&path, Duration::from_secs(30)).expect("answered");
        assert!(read.too_large, "over the budget is refused");
        assert_eq!(read.content_base64, None);
        assert_eq!(read.size, MAX_READ_BYTES + 1);
    }

    #[test]
    fn a_recorded_directory_is_not_a_file() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().display().to_string();
        let error = read_within(&path, Duration::from_secs(10)).expect_err("a directory");
        assert_eq!(error.code, codes::FILE_NOT_A_FILE);
    }

    #[test]
    fn a_missing_recorded_file_is_not_found() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("gone.html").display().to_string();
        let error = read_within(&path, Duration::from_secs(10)).expect_err("missing");
        assert_eq!(error.code, codes::FILE_NOT_FOUND);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_final_component_is_refused() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let target = written(dir.path(), "secret.txt", b"not for the chat");
        let link = dir.path().join("report.html");
        std::os::unix::fs::symlink(&target, &link).expect("create the link");
        let error = read_within(&link.display().to_string(), Duration::from_secs(10))
            .expect_err("a link at the final component");
        assert_eq!(error.code, codes::FILE_NOT_A_FILE);
    }

    /// A file symbolic link on Windows. It needs the symlink privilege or Developer Mode, so it is ignored by default and
    /// proves nothing when skipped: run `--ignored` where the privilege is granted. The junction test is the default check.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the symlink privilege or Developer Mode; run with --ignored where it is granted"]
    fn a_symlink_at_the_final_component_is_refused() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let target = written(dir.path(), "secret.txt", b"not for the chat");
        let link = dir.path().join("report.html");
        std::os::windows::fs::symlink_file(&target, &link).expect("create the file symlink");
        let error = read_within(&link.display().to_string(), Duration::from_secs(10))
            .expect_err("a link at the final component");
        assert_eq!(error.code, codes::FILE_NOT_A_FILE);
    }

    /// A junction at the final component is a reparse point and needs no privilege, so this runs on every Windows host.
    #[cfg(windows)]
    #[test]
    fn a_junction_at_the_final_component_is_refused() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let folder = dir.path().join("real");
        std::fs::create_dir(&folder).expect("a real folder");
        let link = dir.path().join("report.html");
        let made = massorca_process::command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&folder)
            .status()
            .expect("run mklink");
        assert!(made.success(), "mklink /J makes the junction");
        let error = read_within(&link.display().to_string(), Duration::from_secs(10))
            .expect_err("a junction at the final component");
        assert_eq!(error.code, codes::FILE_NOT_A_FILE);
        // Remove the junction itself, never the folder it points to.
        std::fs::remove_dir(&link).expect("remove the junction");
    }

    #[cfg(unix)]
    #[test]
    fn a_parent_directory_link_is_followed_only_the_final_component_is_checked() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("a real directory");
        let link_dir = dir.path().join("linked");
        std::os::unix::fs::symlink(&real, &link_dir).expect("a parent link");
        written(&real, "report.html", b"ok");
        let path = link_dir.join("report.html").display().to_string();
        let read = read_within(&path, Duration::from_secs(10)).expect("served through the parent");
        assert_eq!(decoded(&read), b"ok");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_at_the_recorded_path_does_not_hang_the_read() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let fifo = dir.path().join("pipe.html");
        let made = massorca_process::command("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo makes the FIFO");
        let error = read_within(&fifo.display().to_string(), Duration::from_secs(10))
            .expect_err("a FIFO is not a regular file");
        assert_eq!(error.code, codes::FILE_NOT_A_FILE);
    }

    #[cfg(unix)]
    #[test]
    fn the_no_follow_open_of_a_fifo_returns_without_a_writer() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let fifo = dir.path().join("pipe.html");
        let made = massorca_process::command("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo makes the FIFO");
        let (sender, receiver) = mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let _ = sender.send(open_no_follow(&path.display().to_string()).is_ok());
        });
        let opened = receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("the non-blocking open returns with no writer");
        assert!(opened);
    }
}
