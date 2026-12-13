//! The terminal methods except the attach stream (capability `terminals/1`, decision 0035). Blocking manager calls run on the
//! blocking pool; the attach stream lives in `terminal_attach`.

pub(super) mod commands;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_agents::sign_in::SIGN_IN_SCOPE;
use massorca_core_store::{Store, StoreError};
use massorca_core_terminal::pty::PtySize;
use massorca_core_terminal::terminal_path::PathSource;
use massorca_core_terminal::{
    CreateSpec, EnvValue, ExitReason as CoreExitReason, ExitRecord, ExitWait, ShellChoice,
    TerminalError, TerminalInfo, TerminalState as CoreTerminalState,
};
use massorca_core_vault::{SecretValue, VaultError, is_dangerous_env_name};
use massorca_protocol::methods::terminals::{
    self, DEFAULT_COLS, DEFAULT_ROWS, ExitReason, Terminal, TerminalCreateParams, TerminalDetails,
    TerminalExit, TerminalInputParams, TerminalKillParams, TerminalList, TerminalListParams,
    TerminalPathSource, TerminalRef, TerminalRefRemoved, TerminalRefTargetParams,
    TerminalReference, TerminalResizeParams, TerminalState, TerminalWait, TerminalWaitCondition,
    TerminalWaitParams,
};
use massorca_protocol::methods::workspaces::WorkspaceState;
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::secret_refusals::refusal;
use crate::features::sees_account_details;
use crate::features::workspace_domain::{blocking, shared};
use crate::owner::Owner;
use crate::permission::{Permission, Principal, authorize, require_run_scope, scope_terminal_list};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::TERMINALS, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            terminals::CREATE,
            capabilities::TERMINALS,
            Permission::Workspace,
            create,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::LIST,
            capabilities::TERMINALS,
            Permission::Read,
            list,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::SHOW,
            capabilities::TERMINALS,
            Permission::Read,
            show,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::INPUT,
            capabilities::TERMINALS,
            Permission::Workspace,
            input,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::RESIZE,
            capabilities::TERMINALS,
            Permission::Workspace,
            resize,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::KILL,
            capabilities::TERMINALS,
            Permission::Workspace,
            kill,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::CLOSE,
            capabilities::TERMINALS,
            Permission::Workspace,
            close,
        )?,
        registries
            .capabilities
            .register(capabilities::TERMINAL_WAIT, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::TERMINAL_SECRETS_ENV, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            terminals::WAIT,
            capabilities::TERMINAL_WAIT,
            Permission::Read,
            wait,
        )?,
        registries
            .capabilities
            .register(capabilities::TERMINAL_REFERENCE, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::TERMINAL_HOST, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            terminals::REF_ADD,
            capabilities::TERMINAL_REFERENCE,
            Permission::Workspace,
            ref_add,
        )?,
        registries.methods.register(
            Owner::Core,
            terminals::REF_REMOVE,
            capabilities::TERMINAL_REFERENCE,
            Permission::Workspace,
            ref_remove,
        )?,
    ])
}

/// Whether `principal` may open a terminal in `workspace` of `project`: an agent run only in its scope (decision 0191).
/// The run guard checked the selector already; this checks the workspace the handler resolved.
fn terminal_scope(principal: &Principal, workspace: &str, project: &str) -> Result<(), ErrorBody> {
    require_run_scope(principal, terminals::CREATE, Some(workspace), Some(project))
}

async fn create(ctx: RequestCtx, params: TerminalCreateParams) -> Result<Terminal, ErrorBody> {
    if params.include_secrets {
        authorize_secrets_terminal(&ctx.principal)?;
    }
    let domain = shared(&ctx);
    let selector = params.workspace;
    let workspace = blocking(move || domain.show_workspace(&selector)).await?;
    terminal_scope(&ctx.principal, &workspace.id, &workspace.project_id)?;
    // Its removal stops the terminals it finds, so none may start once it has begun.
    if workspace.state == WorkspaceState::Removing {
        return Err(ErrorBody::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", workspace.name),
        ));
    }
    if workspace.missing {
        return Err(ErrorBody::new(
            codes::PATH_NOT_FOUND,
            format!("the workspace directory is missing: {}", workspace.path),
        ));
    }
    let (env, holds_secrets) = build_terminal_env(
        &ctx,
        &workspace.project_id,
        params.env,
        params.include_secrets,
    )
    .await?;
    let spec = CreateSpec {
        cwd: resolve_cwd(&workspace.path, params.cwd.as_deref()),
        workspace_id: workspace.id,
        shell: params.shell.map(|shell| ShellChoice {
            program: shell.program,
            args: shell.args,
        }),
        env,
        size: PtySize {
            cols: params.cols.unwrap_or(DEFAULT_COLS),
            rows: params.rows.unwrap_or(DEFAULT_ROWS),
        },
        title: params.title,
        request_id: params.request_id,
        holds_secrets,
    };
    let manager = ctx.state.terminals.clone();
    let info = on_manager(move || manager.create(spec)).await?;
    Ok(terminal_of(info))
}

/// Only the owner or a host-admin device may create a terminal with vault secrets (decision 0232); agent runs hold
/// host-admin in `Principal::holds` for other calls (decision 0191) and are refused here.
fn authorize_secrets_terminal(principal: &Principal) -> Result<(), ErrorBody> {
    if let Some(run) = principal.run() {
        return Err(ErrorBody::new(
            codes::PERMISSION_DENIED,
            format!(
                "agent run {} may not open a terminal with vault secrets; only the owner or a host-admin device may",
                run.session
            ),
        ));
    }
    authorize(principal, Permission::HostAdmin)
}

async fn build_terminal_env(
    ctx: &RequestCtx,
    project_id: &str,
    caller_env: BTreeMap<String, String>,
    include_secrets: bool,
) -> Result<(BTreeMap<String, EnvValue>, bool), ErrorBody> {
    if !include_secrets {
        let env = caller_env
            .into_iter()
            .map(|(name, value)| (name, EnvValue::new(value)))
            .collect();
        return Ok((env, false));
    }
    if let Some(name) = caller_env.keys().find(|name| is_dangerous_env_name(name)) {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "environment variable `{name}` cannot be set when creating a terminal with vault secrets"
            ),
        ));
    }
    let vault_vars = read_vault_environment(ctx, project_id.to_owned()).await?;
    if let Some((name, _)) = vault_vars
        .iter()
        .find(|(name, _)| is_reserved_vault_name(name))
    {
        return Err(refusal(VaultError::ReservedName { name: name.clone() }));
    }
    let holds_secrets = !vault_vars.is_empty();
    let mut env = BTreeMap::new();
    for (name, value) in vault_vars {
        insert_env(&mut env, name, EnvValue::new(value.expose().to_owned()));
    }
    for (name, value) in caller_env {
        insert_env(&mut env, name, EnvValue::new(value));
    }
    Ok((env, holds_secrets))
}

async fn read_vault_environment(
    ctx: &RequestCtx,
    project_id: String,
) -> Result<Vec<(String, SecretValue)>, ErrorBody> {
    let vault = Arc::clone(&ctx.state.vault);
    let work = ctx.state.activity.enter();
    match tokio::task::spawn_blocking(move || {
        let _work = work;
        vault.environment_for(&project_id)
    })
    .await
    {
        Ok(Ok(variables)) => Ok(variables),
        Ok(Err(error)) => Err(refusal(error)),
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the vault task failed: {error}"),
        )),
    }
}

fn is_reserved_vault_name(name: &str) -> bool {
    name.to_ascii_uppercase().starts_with("MASSORCA_") || is_dangerous_env_name(name)
}

fn insert_env(env: &mut BTreeMap<String, EnvValue>, name: String, value: EnvValue) {
    env.retain(|existing, _| !env_names_match(existing, &name));
    env.insert(name, value);
}

fn env_names_match(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

async fn list(ctx: RequestCtx, params: TerminalListParams) -> Result<TerminalList, ErrorBody> {
    let workspace_id = match params.workspace {
        Some(selector) => {
            let domain = shared(&ctx);
            Some(blocking(move || domain.show_workspace(&selector)).await?.id)
        }
        None => None,
    };
    let infos = ctx
        .state
        .terminals
        .list_async(workspace_id.as_deref())
        .await
        .map_err(error_of)?;
    let (principal, store, manager) = (
        ctx.principal.clone(),
        ctx.state.store.clone(),
        ctx.state.terminals.clone(),
    );
    on_store(move || {
        let references = match workspace_id.as_deref() {
            Some(ws_id) => {
                let rows = store
                    .list_terminal_references(ws_id)
                    .map_err(store_error_of)?;
                rows.into_iter()
                    .filter_map(|row| {
                        let info = manager.get(&row.terminal_id).ok()?;
                        Some(TerminalReference {
                            terminal: terminal_for(&principal, info),
                            referenced_from: row.source_workspace_id,
                        })
                    })
                    .collect()
            }
            None => Vec::new(),
        };
        Ok(terminal_list(&principal, &store, infos, references))
    })
    .await
}

/// `terminal.list` for `principal`: an agent run sees only its scope's terminals and references (decision 0191, G-d;
/// decision 0231), and non-HostAdmin callers never see referenced `holds_secrets` terminals.
fn terminal_list(
    principal: &Principal,
    store: &Store,
    infos: Vec<TerminalInfo>,
    references: Vec<TerminalReference>,
) -> TerminalList {
    let terminals = infos
        .into_iter()
        .map(|info| terminal_for(principal, info))
        .collect();
    scope_terminal_list(
        principal,
        store,
        TerminalList {
            terminals,
            references,
        },
    )
}

fn store_error_of(error: StoreError) -> ErrorBody {
    match error {
        StoreError::Constraint { .. } => {
            ErrorBody::new(codes::WORKSPACE_NOT_FOUND, error.to_string())
        }
        other => ErrorBody::new(codes::INTERNAL, other.to_string()),
    }
}

fn check_ref_scope(
    principal: &Principal,
    store: &Store,
    method: &str,
    target_ws_id: &str,
    target_project_id: &str,
    source_ws_id: &str,
) -> Result<(), ErrorBody> {
    require_run_scope(
        principal,
        method,
        Some(target_ws_id),
        Some(target_project_id),
    )?;
    if principal.run().is_some() {
        let source_project_id = store
            .get_workspace(source_ws_id)
            .map_err(store_error_of)?
            .map(|row| row.project_id);
        require_run_scope(
            principal,
            method,
            Some(source_ws_id),
            source_project_id.as_deref(),
        )?;
    }
    Ok(())
}

async fn ref_add(
    ctx: RequestCtx,
    params: TerminalRefTargetParams,
) -> Result<TerminalReference, ErrorBody> {
    let domain = shared(&ctx);
    let selector = params.workspace;
    let target_ws = blocking(move || domain.show_workspace(&selector)).await?;
    if target_ws.state == WorkspaceState::Removing {
        return Err(ErrorBody::new(
            codes::WORKSPACE_NOT_FOUND,
            format!("workspace `{}` is being removed", target_ws.name),
        ));
    }
    let info = ctx
        .state
        .terminals
        .get_async(&params.terminal)
        .await
        .map_err(error_of)?;
    if info.holds_secrets {
        authorize(&ctx.principal, Permission::HostAdmin)?;
    }
    if info.workspace_id == target_ws.id {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!(
                "terminal {} already belongs to workspace `{}`",
                info.id, target_ws.name
            ),
        ));
    }
    let principal = ctx.principal.clone();
    let store = ctx.state.store.clone();
    let target_ws_id = target_ws.id.clone();
    let target_project_id = target_ws.project_id.clone();
    let terminal_id = info.id.clone();
    let source_ws_id = info.workspace_id.clone();
    let row = on_store(move || {
        check_ref_scope(
            &principal,
            &store,
            terminals::REF_ADD,
            &target_ws_id,
            &target_project_id,
            &source_ws_id,
        )?;
        store
            .add_terminal_reference(&target_ws_id, &terminal_id, &source_ws_id)
            .map_err(store_error_of)
    })
    .await?;
    Ok(TerminalReference {
        terminal: terminal_for(&ctx.principal, info),
        referenced_from: row.source_workspace_id,
    })
}

async fn ref_remove(
    ctx: RequestCtx,
    params: TerminalRefTargetParams,
) -> Result<TerminalRefRemoved, ErrorBody> {
    let domain = shared(&ctx);
    let selector = params.workspace;
    let target_ws = blocking(move || domain.show_workspace(&selector)).await?;
    let live_info = ctx.state.terminals.get_async(&params.terminal).await.ok();
    if let Some(info) = &live_info
        && info.holds_secrets
    {
        authorize(&ctx.principal, Permission::HostAdmin)?;
    }
    let principal = ctx.principal.clone();
    let store = ctx.state.store.clone();
    let target_ws_id = target_ws.id.clone();
    let target_project_id = target_ws.project_id.clone();
    let terminal_id = params.terminal.clone();
    let live_source_ws = live_info.map(|info| info.workspace_id);
    let removed = on_store(move || {
        let source_ws = match live_source_ws {
            Some(source) => Some(source),
            None => store
                .get_terminal_reference(&target_ws_id, &terminal_id)
                .map_err(store_error_of)?
                .map(|row| row.source_workspace_id),
        };
        match source_ws.as_deref() {
            Some(source_ws_id) => check_ref_scope(
                &principal,
                &store,
                terminals::REF_REMOVE,
                &target_ws_id,
                &target_project_id,
                source_ws_id,
            )?,
            None => require_run_scope(
                &principal,
                terminals::REF_REMOVE,
                Some(&target_ws_id),
                Some(&target_project_id),
            )?,
        }
        store
            .remove_terminal_reference(&target_ws_id, &terminal_id)
            .map_err(store_error_of)
    })
    .await?;
    Ok(TerminalRefRemoved {
        workspace_id: target_ws.id,
        terminal_id: params.terminal,
        removed,
    })
}

async fn show(ctx: RequestCtx, params: TerminalRef) -> Result<TerminalDetails, ErrorBody> {
    ctx.state
        .terminals
        .get_async(&params.terminal)
        .await
        .map(|info| TerminalDetails {
            path_source: Some(path_source_of(info.path_source)),
            terminal: terminal_for(&ctx.principal, info),
        })
        .map_err(error_of)
}

/// Refuses a caller below host-admin scope on the terminal of an agent run that holds vault secrets (decision 0071):
/// reading, attaching to, resizing or writing to it.
pub(super) async fn require_admin_for_terminal(
    ctx: &RequestCtx,
    terminal: &str,
) -> Result<(), ErrorBody> {
    if authorize(&ctx.principal, Permission::HostAdmin).is_ok() {
        return Ok(());
    }
    // The terminal's own mark, set at its creation: an exited terminal of an earlier run keeps it.
    let holds = ctx
        .state
        .terminals
        .get_async(terminal)
        .await
        .is_ok_and(|info| info.holds_secrets);
    if holds {
        return authorize(&ctx.principal, Permission::HostAdmin);
    }
    Ok(())
}

async fn input(ctx: RequestCtx, params: TerminalInputParams) -> Result<(), ErrorBody> {
    require_admin_for_terminal(&ctx, &params.terminal).await?;
    let bytes = params.decode_data().map_err(|error| {
        let code = match error {
            terminals::InputDecodeError::InvalidBase64 => codes::REQUEST_INVALID_PARAMS,
            terminals::InputDecodeError::TooLarge { .. } => codes::TERMINAL_INPUT_TOO_LARGE,
        };
        ErrorBody::new(code, error.to_string())
    })?;
    let id = params.terminal;
    let manager = ctx.state.terminals.clone();
    on_manager(move || manager.input(&id, &bytes)).await
}

async fn resize(ctx: RequestCtx, params: TerminalResizeParams) -> Result<Terminal, ErrorBody> {
    require_admin_for_terminal(&ctx, &params.terminal).await?;
    let id = params.terminal;
    let size = PtySize {
        cols: params.cols,
        rows: params.rows,
    };
    let manager = ctx.state.terminals.clone();
    let info = on_manager(move || manager.resize(&id, size)).await?;
    Ok(terminal_of(info))
}

async fn kill(ctx: RequestCtx, params: TerminalKillParams) -> Result<Terminal, ErrorBody> {
    let id = params.terminal;
    let force = params.force;
    let manager = ctx.state.terminals.clone();
    let info = on_manager(move || manager.kill(&id, force)).await?;
    Ok(terminal_of(info))
}

async fn close(ctx: RequestCtx, params: TerminalRef) -> Result<Terminal, ErrorBody> {
    let id = params.terminal;
    let manager = ctx.state.terminals.clone();
    let info = on_manager(move || manager.close(&id)).await?;
    let store = ctx.state.store.clone();
    let closed_id = info.id.clone();
    let _ = on_store(move || {
        let _ = store.delete_terminal_references_by_terminal(&closed_id);
        Ok(())
    })
    .await;
    Ok(terminal_of(info))
}

/// Waits for the terminal's exit for at most the time this call holds (see `wait_timeout`).
async fn wait(ctx: RequestCtx, params: TerminalWaitParams) -> Result<TerminalWait, ErrorBody> {
    let timeout = wait_timeout(params.timeout_ms);
    let id = params.terminal;
    let manager = ctx.state.terminals.clone();
    let waited = id.clone();
    match on_manager(move || manager.wait_for_exit(&waited, timeout)).await? {
        ExitWait::Exited(info) => Ok(wait_of(id, params.condition, true, info)),
        ExitWait::TimedOut(info) => Ok(wait_of(id, params.condition, false, info)),
        ExitWait::Gone => Err(ErrorBody::new(
            codes::TERMINAL_GONE,
            format!("terminal {id} was closed while it was being waited on"),
        )),
        ExitWait::TooManyWaits => Err(ErrorBody::new(
            codes::TERMINAL_LIMIT_REACHED,
            "too many terminal waits are in progress; try again".to_owned(),
        )),
    }
}

fn wait_of(
    id: String,
    condition: TerminalWaitCondition,
    satisfied: bool,
    info: TerminalInfo,
) -> TerminalWait {
    TerminalWait {
        terminal: id,
        condition,
        satisfied,
        status: state_of(info.state),
        exit: info.exit.map(exit_of),
    }
}

/// `cwd` relative to the workspace root, or absolute as given (`Path::join` keeps an absolute path as is).
fn resolve_cwd(workspace_path: &str, cwd: Option<&str>) -> PathBuf {
    let root = Path::new(workspace_path);
    match cwd {
        Some(cwd) => root.join(cwd),
        None => root.to_path_buf(),
    }
}

/// Runs one blocking store/scope check and preserves its [`ErrorBody`].
async fn on_store<T, F>(call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ErrorBody> + Send + 'static,
{
    match tokio::task::spawn_blocking(call).await {
        Ok(result) => result,
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the terminal store task failed: {error}"),
        )),
    }
}

/// Runs one manager call on the blocking pool and maps its refusal to the protocol error.
pub(crate) async fn on_manager<T, F>(call: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, TerminalError> + Send + 'static,
{
    match tokio::task::spawn_blocking(call).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error_of(error)),
        Err(error) => Err(ErrorBody::new(
            codes::INTERNAL,
            format!("the terminal task failed: {error}"),
        )),
    }
}

pub(crate) fn error_of(error: TerminalError) -> ErrorBody {
    let code = match &error {
        TerminalError::NotFound => codes::TERMINAL_NOT_FOUND,
        TerminalError::Exited => codes::TERMINAL_EXITED,
        TerminalError::InvalidSize => codes::TERMINAL_INVALID_SIZE,
        TerminalError::CwdNotFound(_) => codes::PATH_NOT_FOUND,
        TerminalError::CwdNotDirectory(_) => codes::PATH_NOT_DIRECTORY,
        TerminalError::ShellNotFound(_) | TerminalError::Spawn(_) => codes::TERMINAL_SPAWN_FAILED,
        TerminalError::LimitReached | TerminalError::TooManyAttachments => {
            codes::TERMINAL_LIMIT_REACHED
        }
        TerminalError::InputTooLarge => codes::TERMINAL_INPUT_TOO_LARGE,
        TerminalError::Io(_) => codes::INTERNAL,
    };
    ErrorBody::new(code, error.to_string())
}

/// A terminal as `principal` may see it: a sign-in terminal's cwd is the account's home, hidden below `workspace`.
fn terminal_for(principal: &Principal, info: TerminalInfo) -> Terminal {
    let mut terminal = terminal_of(info);
    if terminal.workspace_id == SIGN_IN_SCOPE && !sees_account_details(principal) {
        terminal.cwd = String::new();
    }
    terminal
}

pub(crate) fn terminal_of(info: TerminalInfo) -> Terminal {
    Terminal {
        id: info.id,
        workspace_id: info.workspace_id,
        state: state_of(info.state),
        title: info.title,
        cols: info.cols,
        rows: info.rows,
        pid: info.pid,
        shell: info.shell,
        cwd: info.cwd,
        created_at_ms: info.created_at_ms,
        exit: info.exit.map(exit_of),
        holds_secrets: info.holds_secrets,
        git_credential_guard: info.git_credential_guard,
    }
}

/// The protocol's name for where a terminal's PATH came from (TERM-17).
fn path_source_of(source: PathSource) -> TerminalPathSource {
    match source {
        PathSource::Registry => TerminalPathSource::Registry,
        PathSource::Inherited => TerminalPathSource::Inherited,
    }
}

fn state_of(state: CoreTerminalState) -> TerminalState {
    match state {
        CoreTerminalState::Live => TerminalState::Live,
        CoreTerminalState::Unverifiable => TerminalState::Unverifiable,
        CoreTerminalState::Exited => TerminalState::Exited,
    }
}

fn exit_of(record: ExitRecord) -> TerminalExit {
    TerminalExit {
        code: record.code,
        signal: record.signal,
        reason: match record.reason {
            CoreExitReason::Exited => ExitReason::Exited,
            CoreExitReason::Killed => ExitReason::Killed,
            CoreExitReason::ServiceStopped => ExitReason::ServiceStopped,
        },
        at_ms: record.at_ms,
    }
}

/// The wait one call holds: the requested time, capped at the service's cap; without a request, the cap.
fn wait_timeout(requested_ms: Option<u64>) -> Duration {
    let cap = terminals::MAX_WAIT_MS;
    Duration::from_millis(requested_ms.unwrap_or(cap).min(cap))
}

#[cfg(test)]
mod tests {
    /// `terminal.list` keeps a run's terminals in its scope, by the workspace's project in the store; a workspace the
    /// store no longer has is in no scope (decision 0191, G-d).
    #[test]
    fn a_run_lists_only_its_scopes_terminals_through_the_handler_function() {
        use std::sync::Arc;

        use massorca_core_agents::RunIdentity;
        use massorca_core_store::{
            ProjectKind, ProjectRow, Store, WorkspaceKind, WorkspaceRow, WorkspaceState,
        };
        use massorca_core_terminal::terminal_path::PathSource;
        use massorca_core_terminal::{TerminalInfo, TerminalState};

        use super::terminal_list;
        use crate::permission::Principal;

        let store = Store::open_in_memory().unwrap();
        for project in ["proj-1", "proj-2"] {
            store
                .insert_project(&ProjectRow {
                    id: project.to_owned(),
                    kind: ProjectKind::Folder,
                    path: format!("/p/{project}"),
                    path_key: format!("/p/{project}"),
                    name: project.to_owned(),
                    workspaces_root: format!("/p/{project}-ws"),
                    added_at: 0,
                    base_ref: None,
                    icon: None,
                })
                .unwrap();
        }
        for (id, project) in [("ws-1", "proj-1"), ("ws-2", "proj-1"), ("ws-3", "proj-2")] {
            store
                .insert_workspace(&WorkspaceRow {
                    in_place: false,
                    id: id.to_owned(),
                    project_id: project.to_owned(),
                    kind: WorkspaceKind::Folder,
                    name: id.to_owned(),
                    path: format!("/w/{id}"),
                    path_key: format!("/w/{id}"),
                    branch: None,
                    base_ref: None,
                    created_branch: false,
                    state: WorkspaceState::Ready,
                    request_id: None,
                    created_at: 0,
                    comment: None,
                    name_generated: false,
                })
                .unwrap();
        }
        let info = |id: &str, workspace: &str| TerminalInfo {
            id: id.to_owned(),
            workspace_id: workspace.to_owned(),
            state: TerminalState::Live,
            title: None,
            cols: 80,
            rows: 24,
            pid: None,
            shell: "sh".to_owned(),
            cwd: String::new(),
            created_at_ms: 0,
            last_output_at_ms: None,
            exit: None,
            holds_secrets: false,
            git_credential_guard: false,
            path_source: PathSource::Inherited,
        };
        let run = |workspace_only: bool| {
            Principal::Run(Arc::new(RunIdentity {
                session: "run-1".to_owned(),
                workspace: "ws-1".to_owned(),
                project: "proj-1".to_owned(),
                workspace_only,
            }))
        };
        let listed = |principal: &Principal, workspace_gone: &str| {
            let infos = vec![
                info("t-1", "ws-1"),
                info("t-2", "ws-2"),
                info("t-3", "ws-3"),
                info("t-gone", workspace_gone),
            ];
            terminal_list(principal, &store, infos, Vec::new())
                .terminals
                .into_iter()
                .map(|terminal| terminal.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(listed(&run(false), "ws-removed"), vec!["t-1", "t-2"]);
        assert_eq!(listed(&run(true), "ws-removed"), vec!["t-1"]);
        assert_eq!(listed(&Principal::Owner, "ws-removed").len(), 4);
    }

    use std::time::Duration;

    use massorca_protocol::methods::terminals::MAX_WAIT_MS;

    use super::{authorize_secrets_terminal, is_reserved_vault_name, terminal_scope, wait_timeout};
    use crate::permission::tests::{contained_run_principal, run_principal};
    use crate::permission::{Principal, Scopes};

    #[test]
    fn only_the_owner_and_host_admin_devices_may_create_a_secrets_terminal() {
        use std::sync::Arc;

        assert!(authorize_secrets_terminal(&Principal::Owner).is_ok());
        let admin = Principal::Device {
            id: Arc::from("admin-dev"),
            scopes: Scopes::ADMIN,
        };
        assert!(authorize_secrets_terminal(&admin).is_ok());

        let standard = Principal::Device {
            id: Arc::from("phone"),
            scopes: Scopes::STANDARD,
        };
        assert_eq!(
            authorize_secrets_terminal(&standard).unwrap_err().code,
            massorca_protocol::codes::PERMISSION_DENIED
        );
        assert_eq!(
            authorize_secrets_terminal(&run_principal())
                .unwrap_err()
                .code,
            massorca_protocol::codes::PERMISSION_DENIED
        );
        assert!(is_reserved_vault_name("MASSORCA_HOME"));
        assert!(is_reserved_vault_name("LD_PRELOAD"));
        assert!(!is_reserved_vault_name("DEMO_VAR"));
    }

    #[test]
    fn a_run_opens_terminals_only_in_its_scope() {
        assert!(terminal_scope(&run_principal(), "ws-9", "proj-1").is_ok());
        let refused = terminal_scope(&run_principal(), "ws-2", "proj-2").unwrap_err();
        assert_eq!(refused.code, massorca_protocol::codes::PERMISSION_RUN_SCOPE);
        assert!(
            refused.message.starts_with("terminal.create"),
            "{}",
            refused.message
        );
        // A conversation or team-folder run only in its own workspace.
        assert!(terminal_scope(&contained_run_principal(), "ws-1", "proj-1").is_ok());
        assert!(terminal_scope(&contained_run_principal(), "ws-9", "proj-1").is_err());
        assert!(terminal_scope(&Principal::Owner, "ws-2", "proj-2").is_ok());
    }

    #[test]
    fn a_wait_call_is_capped_at_the_service_cap_and_defaults_to_it() {
        let cap = Duration::from_millis(MAX_WAIT_MS);
        assert_eq!(wait_timeout(None), cap);
        assert_eq!(wait_timeout(Some(u64::MAX)), cap);
        assert_eq!(wait_timeout(Some(5_000)), Duration::from_secs(5));
        assert_eq!(wait_timeout(Some(0)), Duration::ZERO);
    }
}
