//! `history.list` and `history.show` (capability `history/1`, decision 0157): the Claude Code and Codex conversations this host
//! kept, read from their session logs where the service runs. Read-only; a read never reaches a folder the service does not
//! look in (the user's home, its credential homes and the accounts of the store).

pub(super) mod commands;

use massorca_core_agents::history::{self, HistoryHome};
use massorca_protocol::methods::history::{
    HistoryImportParams, HistoryImportResult, HistoryList, HistoryListParams, HistoryShow,
    HistoryShowParams, IMPORT, LIST, SHOW,
};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::owner::Owner;
use crate::permission::Permission;
use crate::registry::RegistrationHandle;
use crate::store_blocking;

// Host-admin only: the texts are the host user's own conversations and may hold secrets (decisions 0071, 0157).
pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![
        registries
            .capabilities
            .register(capabilities::HISTORY, Owner::Core)?,
        registries
            .capabilities
            .register(capabilities::HISTORY_IMPORT, Owner::Core)?,
        registries.methods.register(
            Owner::Core,
            LIST,
            capabilities::HISTORY,
            Permission::HostAdmin,
            |ctx: RequestCtx, params: Option<HistoryListParams>| async move {
                list(&ctx.state, params.unwrap_or_default()).await
            },
        )?,
        registries.methods.register(
            Owner::Core,
            SHOW,
            capabilities::HISTORY,
            Permission::HostAdmin,
            |ctx: RequestCtx, params: HistoryShowParams| async move {
                show(&ctx.state, params).await
            },
        )?,
        registries.methods.register(
            Owner::Core,
            IMPORT,
            capabilities::HISTORY_IMPORT,
            Permission::HostAdmin,
            import,
        )?,
    ])
}

async fn list(state: &AppState, params: HistoryListParams) -> Result<HistoryList, ErrorBody> {
    if let Some(kind) = &params.kind
        && history::reader(kind).is_none()
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("no conversation history for the kind `{kind}`"),
        ));
    }
    let homes = homes(state, params.kind.as_deref()).await?;
    let kind = params.kind;
    blocking_read(state, move || history::list(&homes, kind.as_deref())).await
}

async fn show(state: &AppState, params: HistoryShowParams) -> Result<HistoryShow, ErrorBody> {
    let not_found = || {
        ErrorBody::new(
            codes::HISTORY_NOT_FOUND,
            "no conversation with that id on this host",
        )
    };
    let kind = history::parse_id(&params.id)
        .map(|(kind, _, _)| kind.to_owned())
        .ok_or_else(not_found)?;
    let homes = homes(state, Some(kind.as_str())).await?;
    let offset = params.offset.unwrap_or(0);
    let limit = params.limit.map_or(history::DEFAULT_PAGE, |limit| {
        usize::try_from(limit).unwrap_or(history::MAX_PAGE)
    });
    let id = params.id;
    blocking_read(state, move || history::show(&homes, &id, offset, limit))
        .await?
        .ok_or_else(not_found)
}

async fn import(
    ctx: RequestCtx,
    params: HistoryImportParams,
) -> Result<HistoryImportResult, ErrorBody> {
    let not_found = || {
        ErrorBody::new(
            codes::HISTORY_NOT_FOUND,
            "no conversation with that id on this host",
        )
    };
    let kind = history::parse_id(&params.id)
        .map(|(kind, _, _)| kind.to_owned())
        .ok_or_else(not_found)?;
    let homes = homes(&ctx.state, Some(kind.as_str())).await?;
    let id = params.id;
    let imported = blocking_read(&ctx.state, move || history::read_for_import(&homes, &id))
        .await?
        .ok_or_else(not_found)?;
    let grant = super::agents::secret_grant(&ctx);
    super::agents::on_agents(&ctx, move |agents| {
        agents.import_history(imported, &params.workspace, params.title.as_deref(), grant)
    })
    .await
}

/// The folders of the kinds asked for: the usual folder, the credential home and each account's, per kind.
async fn homes(state: &AppState, kind: Option<&str>) -> Result<Vec<HistoryHome>, ErrorBody> {
    let rows = store_blocking::run(state, |store| store.list_all_agent_accounts()).await?;
    let kinds: Vec<&str> = match kind {
        Some(kind) => vec![kind],
        None => history::readers()
            .iter()
            .map(|reader| reader.kind())
            .collect(),
    };
    let mut homes = Vec::new();
    for kind in kinds {
        let accounts: Vec<&str> = rows
            .iter()
            .filter(|row| row.kind == kind)
            .map(|row| row.id.as_str())
            .collect();
        homes.extend(history::homes(
            &state.usual_homes,
            state.profile.dir(),
            kind,
            &accounts,
        ));
    }
    Ok(homes)
}

/// Runs one read of the logs on the blocking pool, counted as work for the shutdown.
async fn blocking_read<T, F>(state: &AppState, read: F) -> Result<T, ErrorBody>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let work = state.activity.enter();
    tokio::task::spawn_blocking(move || {
        let _work = work;
        read()
    })
    .await
    .map_err(|_| ErrorBody::new(codes::INTERNAL, "the history read did not finish"))
}
