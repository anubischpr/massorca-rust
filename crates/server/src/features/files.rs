//! `file.list` and `file.read` (decision 0136): a workspace's files, read-only. Every path is spelled portably and the
//! location it resolves to, links and junctions followed, must stay inside the workspace root; the checks are
//! `massorca_core_files`, which `git.file_content` shares (decision 0103). Git worktrees and folder workspaces alike.
//! `file.read_recorded` (REM-27) serves an absolute path only when the chat's journal records it as written; only the
//! final component is checked, parent directories may be links.
//! `file.search` (decision 0185) walks the same way, one checked open per folder.

pub(super) mod commands;
mod search;

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use massorca_core_agents::credentials;
use massorca_core_agents::kind::{KindDecl, OneshotDecl, PROMPT_PLACEHOLDER};
use massorca_core_files::{
    Bounded, ContainedRoot, Containment, DirItem, EntryDetails, EntryKind, Located, PathRefusal,
    PinnedDir, Refusal, Spelling, is_absent, read_bounded, spell,
};
use massorca_protocol::methods::agents::{AgentKind, KindModelChoice, PackageState, SignIn};
use massorca_protocol::methods::files::{
    self, DEFAULT_COMPLETE_MAX_TOKENS, DEFAULT_LIST_LIMIT, DEFAULT_SEARCH_LIMIT, FileComplete,
    FileCompleteParams, FileEntry, FileKind, FileList, FileListParams, FileRead, FileReadParams,
    FileReadRecordedParams, FileSearch, FileSearchParams, FileWrite, FileWriteParams,
    MAX_COMPLETE_MAX_TOKENS, MAX_COMPLETE_PREFIX_BYTES, MAX_COMPLETE_SUFFIX_BYTES, MAX_LIST_LIMIT,
    MAX_RANGE_BYTES, MAX_READ_BYTES, MAX_SEARCH_LIMIT, MAX_WRITE_BYTES, language_hint_for_path,
    looks_binary,
};
use massorca_protocol::methods::workspaces::WorkspaceState;
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agents::{on_agents, require_admin_for_session};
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
        registries.methods.register(
            Owner::Core,
            files::WRITE,
            capabilities::FILES,
            Permission::Workspace,
            write,
        )?,
        registries.methods.register(
            Owner::Core,
            files::COMPLETE,
            capabilities::FILES,
            Permission::Workspace,
            complete,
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
    ])
}

async fn list(ctx: RequestCtx, params: FileListParams) -> Result<FileList, ErrorBody> {
    let requested = params.path.unwrap_or_default();
    let spelled = spelled(&requested)?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_LIST_LIMIT)
        .clamp(1, MAX_LIST_LIMIT) as usize;
    let dir = target_dir(&ctx, params.workspace, params.project).await?;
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
    let dir = target_dir(&ctx, params.workspace.clone(), params.project.clone()).await?;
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

/// Hard timeout for fast inline autocomplete calls so typing stays responsive.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(7);
/// Maximum stdout bytes captured from a completion subprocess.
const COMPLETION_OUTPUT_LIMIT: u64 = 16 * 1024;
/// Maximum characters kept in a cleaned ghost-text suggestion.
const COMPLETION_MAX_CHARS: usize = 1024;
/// Maximum lines kept in a cleaned ghost-text suggestion.
const COMPLETION_MAX_LINES: usize = 8;
/// Poll interval while waiting for a completion subprocess.
const COMPLETION_POLL: Duration = Duration::from_millis(20);
/// Environment variables stripped from one-shot completion runs so they carry no agent run identity.
const COMPLETION_STRIP_IDENTITY: [&str; 3] = [
    "MASSORCA_AGENT_SESSION",
    "MASSORCA_AGENT_TOKEN",
    "MASSORCA_AGENT_KIND",
];

/// `file.write`: writes UTF-8 text atomically to a file inside the workspace root, refusing traversal,
/// `.git` folders, oversized payloads, and optional mtime conflicts.
async fn write(ctx: RequestCtx, params: FileWriteParams) -> Result<FileWrite, ErrorBody> {
    let spelled = spelled(&params.path)?;
    if spelled.is_empty() {
        return Err(not_a_file(&params.path));
    }
    if params.content.len() as u64 > MAX_WRITE_BYTES {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("file content exceeds the {MAX_WRITE_BYTES} byte write limit"),
        ));
    }
    let dir = target_dir(&ctx, params.workspace, params.project).await?;
    let requested = params.path;
    let content = params.content;
    let expected_modified_ms = params.expected_modified_ms;
    on_pool(move || {
        write_contained(
            &dir,
            &spelled,
            &requested,
            content.as_bytes(),
            expected_modified_ms,
        )
    })
    .await
}

/// Writes `bytes` safely and atomically to `spelled` inside `dir`, verifying containment and optional `expected_modified_ms`.
fn write_contained(
    dir: &Path,
    spelled: &str,
    requested: &str,
    bytes: &[u8],
    expected_modified_ms: Option<i64>,
) -> Result<FileWrite, ErrorBody> {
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
    let target = match root
        .locate(spelled)
        .map_err(|source| containment_error(requested, Containment::Unreadable(source)))?
    {
        Some(located) => {
            let opened = root
                .open_file(&[], &located)
                .map_err(|error| containment_error(requested, error))?
                .ok_or_else(|| not_found(requested))?;
            let current_mtime = modified_ms_of(&opened.metadata);
            drop(opened);
            if let Some(expected) = expected_modified_ms
                && current_mtime != Some(expected)
            {
                return Err(ErrorBody::new(
                    codes::FILE_UNREADABLE,
                    format!(
                        "`{requested}` changed on disk since it was opened; reload before saving"
                    ),
                ));
            }
            located.location().to_path_buf()
        }
        None => {
            if expected_modified_ms.is_some() {
                return Err(ErrorBody::new(
                    codes::FILE_UNREADABLE,
                    format!(
                        "`{requested}` changed on disk since it was opened; reload before saving"
                    ),
                ));
            }
            let (parent_rel, file_name) = match spelled.rsplit_once('/') {
                Some((parent, name)) => (parent, name),
                None => ("", spelled),
            };
            if file_name.is_empty() || file_name.eq_ignore_ascii_case(".git") {
                return Err(git_folder(requested));
            }
            let parent_located = root
                .locate(parent_rel)
                .map_err(|source| containment_error(requested, Containment::Unreadable(source)))?
                .ok_or_else(|| not_found(requested))?;
            let _pinned = root
                .open_dir(&[], &parent_located)
                .map_err(|error| containment_error(requested, error))?;
            let target = parent_located.location().join(file_name);
            if root.inside_git_dir(&target) {
                return Err(git_folder(requested));
            }
            target
        }
    };

    write_file_atomically(&target, bytes)
        .map_err(|source| containment_error(requested, Containment::Unreadable(source)))?;
    let modified_ms = fs::metadata(&target)
        .ok()
        .and_then(|meta| modified_ms_of(&meta));
    Ok(FileWrite {
        path: spelled.to_owned(),
        size: bytes.len() as u64,
        modified_ms,
    })
}

/// Writes `bytes` to a sibling temp file and replaces `target` atomically (with backup-and-restore on Windows).
fn write_file_atomically(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "target path has no parent directory",
        )
    })?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let mut attempt = 0u32;
    let (tmp_path, mut tmp_file) = loop {
        let candidate = parent.join(format!(".massorca-tmp-{pid}-{stamp}-{attempt}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };

    let write_res = (|| -> io::Result<()> {
        tmp_file.write_all(bytes)?;
        tmp_file.flush()?;
        let _ = tmp_file.sync_all();
        Ok(())
    })();
    drop(tmp_file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    {
        if let Err(err) = fs::rename(&tmp_path, target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        if !target.exists() {
            if let Err(err) = fs::rename(&tmp_path, target) {
                let _ = fs::remove_file(&tmp_path);
                return Err(err);
            }
            return Ok(());
        }
        let bak_path = parent.join(format!(".massorca-bak-{pid}-{stamp}-{attempt}.tmp"));
        if let Err(err) = fs::rename(target, &bak_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, target) {
            let _ = fs::rename(&bak_path, target);
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        let _ = fs::remove_file(&bak_path);
        Ok(())
    }
}

fn modified_ms_of(metadata: &fs::Metadata) -> Option<i64> {
    let modified = metadata.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    i64::try_from(duration.as_millis()).ok()
}

/// Selected lightweight agent + model target for fast inline autocomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FastCompletionTarget {
    kind_id: String,
    program: PathBuf,
    model_id: String,
    model_label: String,
    low_effort: Option<String>,
    tier: u8,
}

/// `file.complete`: fast fill-in-the-middle code completion using the fastest authenticated lightweight agent model.
async fn complete(ctx: RequestCtx, params: FileCompleteParams) -> Result<FileComplete, ErrorBody> {
    let spelled = spelled(&params.path)?;
    if spelled.is_empty() {
        return Err(not_a_file(&params.path));
    }
    let _target_dir = target_dir(&ctx, params.workspace, params.project).await?;
    let max_tokens = params
        .max_tokens
        .unwrap_or(DEFAULT_COMPLETE_MAX_TOKENS)
        .clamp(16, MAX_COMPLETE_MAX_TOKENS);
    let language = params
        .language
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| language_hint_for_path(&spelled))
        .to_owned();
    let prefix = tail_utf8(&params.prefix, MAX_COMPLETE_PREFIX_BYTES).to_owned();
    let suffix = head_utf8(&params.suffix, MAX_COMPLETE_SUFFIX_BYTES).to_owned();
    let state = ctx.state.clone();
    on_pool(move || {
        Ok(run_fast_completion(
            &state,
            &spelled,
            &language,
            &prefix,
            &suffix,
            max_tokens,
            COMPLETION_TIMEOUT,
        ))
    })
    .await
}

/// Runs a short-timeout one-shot completion against the fastest authenticated lightweight agent model.
fn run_fast_completion(
    state: &crate::context::AppState,
    path: &str,
    language: &str,
    prefix: &str,
    suffix: &str,
    max_tokens: u32,
    timeout: Duration,
) -> FileComplete {
    let kinds = state.agents.kinds().kinds;
    let profile_dir = state.profile.dir();
    let mut candidates: Vec<(FastCompletionTarget, KindDecl, Option<PathBuf>)> = Vec::new();

    for kind in &kinds {
        if kind.package.state != PackageState::Enabled || !kind.installed {
            continue;
        }
        let Ok(decl) = state.agents.declared_kind(&kind.id) else {
            continue;
        };
        if decl.oneshot.is_none() {
            continue;
        }
        let Some(target) = select_fast_target_for_kind(kind, &decl) else {
            continue;
        };
        let home = match resolve_completion_account_home(state, profile_dir, &decl) {
            Some(home) => home,
            None => continue,
        };
        candidates.push((target, decl, home));
    }

    candidates.sort_by(|a, b| {
        a.0.tier
            .cmp(&b.0.tier)
            .then_with(|| a.0.kind_id.cmp(&b.0.kind_id))
    });
    let Some((target, decl, home)) = candidates.into_iter().next() else {
        return FileComplete {
            completion: String::new(),
            model: None,
            agent_kind: None,
            available: false,
            reason: Some("No fast model agent is signed in.".to_owned()),
        };
    };

    let Some(oneshot) = decl.oneshot.as_ref() else {
        return FileComplete {
            completion: String::new(),
            model: None,
            agent_kind: None,
            available: false,
            reason: Some("No fast model agent supports one-shot completion.".to_owned()),
        };
    };

    let prompt = build_completion_prompt(path, language, prefix, suffix, max_tokens);
    let args = build_completion_args(&decl, oneshot, &target, &prompt);
    let scratch_dir = create_completion_scratch(profile_dir);
    let working_dir = scratch_dir
        .as_ref()
        .map(CompletionScratch::path)
        .unwrap_or(profile_dir);

    let mut command = massorca_process::command(&target.program);
    command.args(&args);
    command.current_dir(working_dir);
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());

    for var in COMPLETION_STRIP_IDENTITY {
        command.env_remove(var);
    }
    for var in &decl.strip_inherited_env {
        command.env_remove(var);
    }
    if let Some(credentials) = decl.credentials.as_ref() {
        for var in &credentials.strip_env {
            command.env_remove(var);
        }
        if let Some(home_dir) = home.as_deref() {
            command.env(&credentials.home_env, home_dir);
        }
    }
    if let Some(accounts) = decl.accounts.as_ref() {
        for var in &accounts.strip_env {
            command.env_remove(var);
        }
    }

    let raw_output = run_completion_process(&mut command, timeout);
    drop(scratch_dir);
    let completion = raw_output
        .map(|stdout| clean_completion_output(&stdout, prefix, suffix))
        .unwrap_or_default();

    FileComplete {
        completion,
        model: Some(target.model_label),
        agent_kind: Some(target.kind_id),
        available: true,
        reason: None,
    }
}

/// Resolves whether `decl` is authenticated and returns its isolated credential home when account-managed.
fn resolve_completion_account_home(
    state: &crate::context::AppState,
    profile_dir: &Path,
    decl: &KindDecl,
) -> Option<Option<PathBuf>> {
    let uses_account_files = decl
        .credentials
        .as_ref()
        .is_some_and(|creds| !creds.files.is_empty());
    if uses_account_files {
        let account = state.store.get_active_agent_account(&decl.id).ok()??;
        let _gate = credentials::lock_homes();
        let home = credentials::usable_account_home(profile_dir, &decl.id, &account).ok()??;
        Some(Some(home))
    } else if matches!(decl.sign_in, Some(SignIn::Host | SignIn::Own)) {
        Some(None)
    } else {
        None
    }
}

/// Selects the fastest lightweight model from `kind` and `decl`, explicitly excluding slow/heavy tiers.
fn select_fast_target_for_kind(kind: &AgentKind, decl: &KindDecl) -> Option<FastCompletionTarget> {
    let program = kind.program_path.as_deref().map(PathBuf::from)?;
    let choices = kind
        .model
        .as_ref()
        .map(|model| model.choices.as_slice())
        .unwrap_or(&[]);
    let (model_id, model_label, tier, efforts) = pick_fast_model_choice(choices)?;
    let low_effort = pick_lowest_effort(decl, efforts.as_deref());
    Some(FastCompletionTarget {
        kind_id: kind.id.clone(),
        program,
        model_id,
        model_label,
        low_effort,
        tier,
    })
}

/// Ranks model choices for fast inline autocomplete and rejects heavy/slow models (Opus, Pro, Max, Sonnet, Fable, Ultra).
fn pick_fast_model_choice(
    choices: &[KindModelChoice],
) -> Option<(String, String, u8, Option<Vec<String>>)> {
    choices
        .iter()
        .filter_map(|choice| {
            let tier = fast_model_tier(&choice.id, &choice.label)?;
            Some((
                choice.id.clone(),
                choice.label.clone(),
                tier,
                choice.efforts.clone(),
            ))
        })
        .min_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.len().cmp(&b.0.len())))
}

/// Returns a priority tier (0 = fastest) for lightweight completion models, or `None` for heavy/unsuitable models.
fn fast_model_tier(id: &str, label: &str) -> Option<u8> {
    let combined = format!("{} {}", id.to_ascii_lowercase(), label.to_ascii_lowercase());
    let has_fast_token = [
        "haiku",
        "flash-lite",
        "flash",
        "nano",
        "spark",
        "mini",
        "lite",
        "fast",
        "small",
    ]
    .iter()
    .any(|token| combined.contains(token));
    if !has_fast_token {
        return None;
    }
    let blocked = [
        "opus",
        "fable",
        "max",
        "ultra",
        "sonnet",
        "xhigh",
        "orchestrator",
    ]
    .iter()
    .any(|token| combined.contains(token));
    if blocked {
        return None;
    }
    if combined.contains("pro") && !combined.contains("flash") && !combined.contains("lite") {
        return None;
    }
    if combined.contains("haiku") || combined.contains("flash-lite") {
        Some(0)
    } else if combined.contains("flash") || combined.contains("nano") {
        Some(1)
    } else {
        Some(2)
    }
}

/// Picks the lowest effort level accepted by both `decl` and the chosen fast model (or `None` if model takes no effort).
fn pick_lowest_effort(decl: &KindDecl, model_efforts: Option<&[String]>) -> Option<String> {
    let effort_decl = decl.effort.as_ref()?;
    if let Some(allowed) = model_efforts
        && allowed.is_empty()
    {
        return None;
    }
    for preferred in ["off", "minimal", "low"] {
        let declared = effort_decl.levels.iter().any(|level| level.id == preferred);
        let allowed = model_efforts.is_none_or(|list| list.iter().any(|item| item == preferred));
        if declared && allowed {
            return Some(preferred.to_owned());
        }
    }
    None
}

/// Builds one-shot CLI arguments for fast inline completion without invoking tools or persisting a session.
fn build_completion_args(
    decl: &KindDecl,
    oneshot: &OneshotDecl,
    target: &FastCompletionTarget,
    prompt: &str,
) -> Vec<String> {
    let mut args: Vec<String> = oneshot
        .args
        .iter()
        .map(|arg| arg.replace(PROMPT_PLACEHOLDER, prompt))
        .collect();
    // Apply lightweight no-tool / single-turn optional flags declared by the kind (e.g. Claude CLI).
    let mut seen_flags: HashSet<&str> = HashSet::new();
    for opt in &oneshot.optional_args {
        if matches!(
            opt.flag.as_str(),
            "--max-turns" | "--no-session-persistence" | "--tools" | "--disallowedTools"
        ) && seen_flags.insert(opt.flag.as_str())
        {
            args.push(opt.flag.clone());
            args.extend(opt.values.iter().cloned());
        }
    }
    if oneshot.model_flag_reuse
        && let Ok(model_args) =
            decl.option_args(Some(&target.model_id), target.low_effort.as_deref())
    {
        args.extend(model_args);
    }
    args
}

/// Builds a compact, single-line FIM prompt (safe for Windows `.cmd` argv launchers) that requests ONLY raw insertion code.
fn build_completion_prompt(
    path: &str,
    language: &str,
    prefix: &str,
    suffix: &str,
    max_tokens: u32,
) -> String {
    let prefix_json = serde_json::to_string(prefix).unwrap_or_else(|_| "\"\"".to_owned());
    let suffix_json = serde_json::to_string(suffix).unwrap_or_else(|_| "\"\"".to_owned());
    let clean_path = path.replace(['\r', '\n'], " ");
    let clean_lang = language.replace(['\r', '\n'], " ");
    format!(
        "Complete the {clean_lang} code in `{clean_path}` at <CURSOR>. \
         Output ONLY the exact raw code to insert at <CURSOR> (at most ~{max_tokens} tokens). \
         No markdown fences, no commentary, no explanation, and do not repeat PREFIX or SUFFIX. \
         PREFIX_JSON={prefix_json} SUFFIX_JSON={suffix_json}"
    )
}

/// Strips markdown fences, echoed prefix/suffix overlaps, and excessive lines from raw completion output.
fn clean_completion_output(raw: &str, prefix: &str, suffix: &str) -> String {
    let mut text = raw.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("```") {
        let mut lines = trimmed.lines();
        let _opening = lines.next();
        let mut inner: Vec<&str> = lines.collect();
        if inner
            .last()
            .is_some_and(|line| line.trim().starts_with("```"))
        {
            inner.pop();
        }
        text = inner.join("\n");
    }
    // Strip leading newline only when the prefix already ends mid-line and model wrapped output.
    if text.starts_with('\n') && !prefix.ends_with('\n') {
        text = text.trim_start_matches('\n').to_owned();
    }
    // Trim trailing whitespace-only lines so ghost text stays crisp.
    while text.ends_with('\n') {
        text.pop();
    }
    // Strip echoed tail of current prefix line if the model repeated it.
    let current_line_prefix = prefix.rsplit('\n').next().unwrap_or(prefix);
    if !current_line_prefix.is_empty() && text.starts_with(current_line_prefix) {
        text = text[current_line_prefix.len()..].to_owned();
    }
    // Strip echoed head of suffix line if the model repeated it.
    let next_line_suffix = suffix.split('\n').next().unwrap_or(suffix);
    if !next_line_suffix.is_empty() && text.ends_with(next_line_suffix) {
        let new_len = text.len() - next_line_suffix.len();
        text.truncate(new_len);
    }
    // Bound line count and char count.
    let mut bounded = String::new();
    for (idx, line) in text.lines().take(COMPLETION_MAX_LINES).enumerate() {
        if idx > 0 {
            bounded.push('\n');
        }
        bounded.push_str(line);
    }
    if bounded.chars().count() > COMPLETION_MAX_CHARS {
        bounded = bounded.chars().take(COMPLETION_MAX_CHARS).collect();
    }
    if bounded.trim().is_empty() {
        return String::new();
    }
    bounded
}

fn tail_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn head_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

struct CompletionScratch(PathBuf);

impl CompletionScratch {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for CompletionScratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn create_completion_scratch(profile_dir: &Path) -> Option<CompletionScratch> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = profile_dir
        .join("tmp")
        .join(format!("complete-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&dir).ok()?;
    Some(CompletionScratch(dir))
}

fn run_completion_process(command: &mut Command, timeout: Duration) -> Option<String> {
    let mut child = command.spawn().ok()?;
    let stdout_rx = spawn_limited_reader(child.stdout.take());
    let stderr_rx = spawn_limited_reader(child.stderr.take());
    let status = wait_child_until(&mut child, timeout);
    let stdout = stdout_rx.recv().unwrap_or_default();
    let _ = stderr_rx.recv();
    match status {
        Some(status) if status.success() => Some(stdout),
        _ => None,
    }
}

fn spawn_limited_reader<R: Read + Send + 'static>(stream: Option<R>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(stream) = stream {
            let _ = stream.take(COMPLETION_OUTPUT_LIMIT).read_to_end(&mut bytes);
        }
        let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    rx
}

fn wait_child_until(child: &mut Child, timeout: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if started.elapsed() < timeout => thread::sleep(COMPLETION_POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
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

/// `file.search` (decision 0185): the walk starts at the workspace or project root, opened as `file.list` opens a directory.
async fn search(ctx: RequestCtx, params: FileSearchParams) -> Result<FileSearch, ErrorBody> {
    let query = search::Query::new(&params.query).ok_or_else(|| {
        ErrorBody::new(codes::REQUEST_INVALID_PARAMS, "the search query is empty")
    })?;
    let limit = params
        .limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT) as usize;
    let dir = target_dir(&ctx, params.workspace, params.project).await?;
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

/// Resolves either a workspace directory or a project root directory for `file.list`, `file.read`,
/// `file.write`, `file.complete`, and `file.search`.
async fn target_dir(
    ctx: &RequestCtx,
    workspace: String,
    project: Option<String>,
) -> Result<PathBuf, ErrorBody> {
    let has_workspace = !workspace.trim().is_empty();
    let project = project.filter(|selector| !selector.trim().is_empty());
    match (has_workspace, project) {
        (true, Some(_)) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "pass either `workspace` or `project`, not both",
        )),
        (false, Some(selector)) => project_dir(ctx, selector).await,
        (true, None) => workspace_dir(ctx, workspace).await,
        (false, None) => Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            "either `workspace` or `project` is required",
        )),
    }
}

/// The root directory of the project `selector` names; a missing directory is refused.
async fn project_dir(ctx: &RequestCtx, selector: String) -> Result<PathBuf, ErrorBody> {
    let domain = shared(ctx);
    let project = workspace_domain::blocking(move || domain.show_project(&selector)).await?;
    let path = PathBuf::from(&project.path);
    if !path.is_dir() {
        return Err(ErrorBody::new(
            codes::PATH_NOT_FOUND,
            format!("the directory of project `{}` is missing", project.name),
        ));
    }
    Ok(path)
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

#[cfg(test)]
mod editor_rpc_tests {
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::KindModelChoice;

    use super::*;

    fn choice(id: &str, label: &str) -> KindModelChoice {
        KindModelChoice {
            id: id.to_owned(),
            label: label.to_owned(),
            default: false,
            efforts: None,
            default_effort: None,
            fast: false,
            variants: Vec::new(),
        }
    }

    #[test]
    fn write_contained_creates_updates_and_guards_mtime_and_traversal() {
        let dir = tempfile::tempdir().expect("temp workspace");
        let created = write_contained(dir.path(), "hello.rs", "hello.rs", b"fn main() {}\n", None)
            .expect("create new file");
        assert_eq!(created.path, "hello.rs");
        assert_eq!(created.size, 13);
        assert!(created.modified_ms.is_some());
        assert_eq!(
            fs::read_to_string(dir.path().join("hello.rs")).unwrap(),
            "fn main() {}\n"
        );

        // Matching mtime succeeds.
        let updated = write_contained(
            dir.path(),
            "hello.rs",
            "hello.rs",
            b"fn main() { println!(\"hi\"); }\n",
            created.modified_ms,
        )
        .expect("update with matching mtime");
        assert_eq!(updated.size, 30);

        // Stale mtime is refused without overwriting file.
        let conflict = write_contained(
            dir.path(),
            "hello.rs",
            "hello.rs",
            b"stale overwrite",
            Some(1),
        )
        .expect_err("stale mtime must fail");
        assert_eq!(conflict.code, codes::FILE_UNREADABLE);
        assert!(conflict.message.contains("changed on disk"));
        assert_eq!(
            fs::read_to_string(dir.path().join("hello.rs")).unwrap(),
            "fn main() { println!(\"hi\"); }\n"
        );

        // Path traversal and .git are rejected by spelled().
        assert_eq!(
            spelled("../escape.txt").unwrap_err().code,
            codes::FILE_OUTSIDE_WORKSPACE
        );
        assert_eq!(
            spelled(".git/config").unwrap_err().code,
            codes::FILE_GIT_FOLDER
        );
    }

    #[test]
    fn fast_model_selector_picks_lightweight_and_rejects_heavy_models() {
        let claude_choices = vec![
            choice("fable", "Fable"),
            choice("opus", "Opus"),
            choice("sonnet", "Sonnet"),
            choice("haiku", "Haiku"),
        ];
        let picked = pick_fast_model_choice(&claude_choices).expect("picks Haiku");
        assert_eq!(picked.0, "haiku");
        assert_eq!(picked.1, "Haiku");
        assert_eq!(picked.2, 0);

        let heavy_only = vec![
            choice("opus", "Opus"),
            choice("gemini-4-pro", "Gemini 4 Pro"),
            choice("gpt-max", "GPT Max"),
            choice("sonnet", "Sonnet"),
        ];
        assert_eq!(
            pick_fast_model_choice(&heavy_only),
            None,
            "heavy models must never be chosen for fast inline autocomplete"
        );

        let mixed = vec![
            choice("gpt-5-mini", "GPT-5 Mini"),
            choice("gemini-3-flash", "Gemini 3 Flash"),
            choice("gemini-3-flash-lite", "Gemini 3 Flash Lite"),
        ];
        let fastest = pick_fast_model_choice(&mixed).expect("picks Flash Lite");
        assert_eq!(fastest.0, "gemini-3-flash-lite");
    }

    #[test]
    fn completion_prompt_is_single_line_and_output_cleaner_strips_fences_and_overlap() {
        let prompt = build_completion_prompt(
            "src/lib.rs",
            "rust",
            "fn add(a: i32, b: i32) -> i32 {\n    ",
            "\n}",
            64,
        );
        assert!(
            !prompt.contains('\n') && !prompt.contains('\r'),
            "prompt must stay single-line for Windows .cmd launchers"
        );

        let fenced = "```rust\n    a + b\n```";
        assert_eq!(
            clean_completion_output(fenced, "fn add(a: i32, b: i32) -> i32 {\n    ", "\n}"),
            "a + b"
        );

        let with_suffix_echo = "x + 1);";
        assert_eq!(
            clean_completion_output(with_suffix_echo, "let y = (", ");"),
            "x + 1"
        );
    }
}
