//! Local conversation history calls (`history/1`, `history-import/1`, decisions 0157, 0246):
//! listing, previewing, and importing Claude Code, Codex, and Antigravity conversations into a
//! workspace. Import refreshes the store's session list from the service so the store never
//! duplicates sessions locally.

use massorca_client::Client;
use massorca_protocol::methods::history::{
    HistoryImportParams, HistoryImportResult, HistoryList, HistoryListParams, HistoryShow,
    HistoryShowParams,
};
use tokio::sync::{mpsc, oneshot};

use super::agents;
use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// One `history.*` call, answered on its oneshot with the service's answer or the reason it was refused.
#[derive(Debug)]
pub(crate) enum HistoryCommand {
    List {
        params: HistoryListParams,
        reply: oneshot::Sender<Result<HistoryList, Refusal>>,
    },
    Show {
        params: HistoryShowParams,
        reply: oneshot::Sender<Result<HistoryShow, Refusal>>,
    },
    Import {
        params: HistoryImportParams,
        reply: oneshot::Sender<Result<HistoryImportResult, Refusal>>,
    },
}

/// Runs one `history.*` call on its own task. On an import that worked, the store's session list
/// is refreshed from the service before the caller gets the result.
pub(super) fn spawn_call(
    client: &Client,
    command: HistoryCommand,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
) {
    let client = client.clone();
    let updates = updates.clone();
    tokio::spawn(async move {
        match command {
            HistoryCommand::List { params, reply } => {
                let result = client
                    .history_list(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            HistoryCommand::Show { params, reply } => {
                let result = client
                    .history_show(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            HistoryCommand::Import { params, reply } => {
                let result = client
                    .history_import(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(imported) = &result {
                    match agents::list_sessions(&client).await {
                        Ok(sessions) => {
                            let _ = updates.send(StoreUpdate::AgentsResync(sessions));
                        }
                        Err(_) => {
                            let _ = updates.send(StoreUpdate::AgentChanged(Box::new(
                                imported.session.clone(),
                            )));
                        }
                    }
                }
                let _ = reply.send(result);
            }
        }
    });
}

/// Answers a `history.*` call while the service link is down.
pub(super) fn refuse(command: HistoryCommand, refusal: Refusal) {
    match command {
        HistoryCommand::List { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        HistoryCommand::Show { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        HistoryCommand::Import { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

impl ServiceHandle {
    /// `history.list`: local conversations discovered on the service's host (capability `history/1`).
    pub async fn history_list(&self, params: HistoryListParams) -> Result<HistoryList, Refusal> {
        self.ask(|reply| Command::History(HistoryCommand::List { params, reply }))
            .await
    }

    /// `history.show`: one page of a conversation's messages (capability `history/1`).
    pub async fn history_show(&self, params: HistoryShowParams) -> Result<HistoryShow, Refusal> {
        self.ask(|reply| Command::History(HistoryCommand::Show { params, reply }))
            .await
    }

    /// `history.import`: imports a local conversation into a workspace (capability `history-import/1`).
    /// Refreshes the store's session list from the service before returning.
    pub async fn history_import(
        &self,
        params: HistoryImportParams,
    ) -> Result<HistoryImportResult, Refusal> {
        self.ask(|reply| Command::History(HistoryCommand::Import { params, reply }))
            .await
    }
}
