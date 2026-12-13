//! `history.list`, `history.show`, and `history.import` (capabilities `history/1`, `history-import/1`, decisions 0157, 0246):
//! the Claude Code, Codex, and Antigravity conversations this host kept, read from the user's external vendor
//! folders where the service runs. Read-only; MassOrca's own managed account directories and native MassOrca
//! sessions are excluded so local import lists match what the user sees in the vendor apps.

pub(super) mod commands;

use std::collections::HashSet;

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
        && !history::supports_kind(kind)
    {
        return Err(ErrorBody::new(
            codes::REQUEST_INVALID_PARAMS,
            format!("no conversation history for the kind `{kind}`"),
        ));
    }
    let homes = homes(state, params.kind.as_deref());
    let owned_refs = owned_vendor_refs(state, params.kind.as_deref()).await?;
    let kind = params.kind;
    blocking_read(state, move || {
        history::list_excluding(&homes, kind.as_deref(), &owned_refs)
    })
    .await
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
    let homes = homes(state, Some(kind.as_str()));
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
    let homes = homes(&ctx.state, Some(kind.as_str()));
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

/// The external vendor folders of the kinds asked for: only the user's own vendor app folders (`default`),
/// never MassOrca's managed credential homes or per-account directories.
fn homes(state: &AppState, kind: Option<&str>) -> Vec<HistoryHome> {
    let kinds: Vec<&str> = match kind {
        Some(kind) => vec![kind],
        None => history::supported_kinds().to_vec(),
    };
    let mut homes = Vec::new();
    for kind in kinds {
        homes.extend(history::external_homes(
            &state.usual_homes,
            state.profile.dir(),
            kind,
        ));
    }
    homes
}

/// Vendor session references already owned by native MassOrca sessions (`imported_from IS NULL`),
/// so sessions launched by MassOrca itself are not surfaced as foreign external conversations.
async fn owned_vendor_refs(
    state: &AppState,
    kind: Option<&str>,
) -> Result<HashSet<(String, String)>, ErrorBody> {
    let kind_filter = kind.map(str::to_owned);
    store_blocking::run(state, move |store| {
        let mut refs = HashSet::new();
        for row in store.list_agent_sessions(None)? {
            if kind_filter
                .as_deref()
                .is_some_and(|wanted| wanted != row.kind)
            {
                continue;
            }
            let Some(agent_ref) = row.agent_ref else {
                continue;
            };
            let trimmed = agent_ref.trim();
            if trimmed.is_empty() {
                continue;
            }
            // Conversations previously imported from external apps remain external vendor conversations;
            // only sessions natively created by MassOrca are excluded here.
            if store.agent_session_imported_from(&row.id)?.is_some() {
                continue;
            }
            refs.insert((row.kind, trimmed.to_owned()));
        }
        Ok(refs)
    })
    .await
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
