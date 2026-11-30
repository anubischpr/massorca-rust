//! `file.list` and `file.read` (decision 0136): a workspace's files, read-only. Every path is spelled portably and the
//! location it resolves to, links and junctions followed, must stay inside the workspace root; the checks are
//! `massorca_core_files`, which `git.file_content` shares (decision 0103). Git worktrees and folder workspaces alike.
//! `file.search` (decision 0185) walks the same way, one checked open per folder.

pub(super) mod commands;
mod search;

use std::cmp::Ordering;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use massorca_core_files::{
    Bounded, ContainedRoot, Containment, DirItem, EntryDetails, EntryKind, Located, PathRefusal,
    PinnedDir, Refusal, Spelling, is_absent, read_bounded, spell,
};
use massorca_protocol::methods::files::{
    self, DEFAULT_LIST_LIMIT, DEFAULT_SEARCH_LIMIT, FileEntry, FileKind, FileList, FileListParams,
    FileRead, FileReadParams, FileSearch, FileSearchParams, MAX_LIST_LIMIT, MAX_RANGE_BYTES,
    MAX_READ_BYTES, MAX_SEARCH_LIMIT, looks_binary,
};
use massorca_protocol::methods::workspaces::WorkspaceState;
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::workspace_domain::{self, shared};
use crate::owner::Owner;
use crate::permission::Permission;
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
            .register(capabilities::FILE_SEARCH, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            files::SEARCH,
            capabilities::FILE_SEARCH,
            Permission::Read,
            search,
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
