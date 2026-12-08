//! Browser tab calls (`browser-tabs/1`, decision 0254): opening, listing, switching, and
//! closing workspace-scoped browser tabs and worktree localhost preview URLs (BRW-07).

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::browser::{
    BrowserCloseParams, BrowserClosed, BrowserList, BrowserListParams, BrowserOpenParams,
    BrowserSwitchParams, BrowserTab,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// One `browser.*` call, answered on its oneshot with the service's answer or refusal.
#[derive(Debug)]
pub(crate) enum BrowserCommand {
    Open {
        params: BrowserOpenParams,
        reply: oneshot::Sender<Result<BrowserTab, Refusal>>,
    },
    List {
        params: BrowserListParams,
        reply: oneshot::Sender<Result<BrowserList, Refusal>>,
    },
    Switch {
        params: BrowserSwitchParams,
        reply: oneshot::Sender<Result<BrowserTab, Refusal>>,
    },
    Close {
        params: BrowserCloseParams,
        reply: oneshot::Sender<Result<BrowserClosed, Refusal>>,
    },
}

/// Runs one `browser.*` call on its own task, updating the store from the service's answer.
pub(super) fn spawn_call(
    client: &Client,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    command: BrowserCommand,
) {
    let client = client.clone();
    let updates = updates.clone();
    tokio::spawn(async move {
        match command {
            BrowserCommand::Open { params, reply } => {
                let result = client
                    .browser_open(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(tab) = &result {
                    let _ = updates.send(StoreUpdate::BrowserTabChanged(tab.clone()));
                }
                let _ = reply.send(result);
            }
            BrowserCommand::List { params, reply } => {
                let is_all = params.workspace.is_none();
                let result = client
                    .browser_list(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if is_all && let Ok(list) = &result {
                    let _ = updates.send(StoreUpdate::BrowserTabsResync(list.tabs.clone()));
                }
                let _ = reply.send(result);
            }
            BrowserCommand::Switch { params, reply } => {
                let result = client
                    .browser_switch(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(tab) = &result {
                    let _ = updates.send(StoreUpdate::BrowserTabChanged(tab.clone()));
                }
                let _ = reply.send(result);
            }
            BrowserCommand::Close { params, reply } => {
                let result = client
                    .browser_close(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(closed) = &result {
                    let _ = updates.send(StoreUpdate::BrowserTabClosed(closed.clone()));
                }
                let _ = reply.send(result);
            }
        }
    });
}

/// Answers a `browser.*` call while the service link is down.
pub(super) fn refuse(command: BrowserCommand, refusal: Refusal) {
    match command {
        BrowserCommand::Open { reply, .. } | BrowserCommand::Switch { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        BrowserCommand::List { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        BrowserCommand::Close { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

/// Lists every browser tab across workspaces on connect. Services without `browser-tabs/1`
/// return an empty list without failing the connection.
pub(super) async fn list_all(client: &Client) -> Result<Vec<BrowserTab>, ClientError> {
    if !client.has_capability(capabilities::BROWSER_TABS) {
        return Ok(Vec::new());
    }
    match client.browser_list(&BrowserListParams::default()).await {
        Ok(list) => Ok(list.tabs),
        Err(ClientError::Remote(_) | ClientError::Protocol(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Refetches one workspace's browser tabs after `browser.tabs_changed`. A missing workspace clears
/// its tabs cleanly.
pub(super) async fn list_workspace(
    client: &Client,
    workspace_id: &str,
) -> Result<StoreUpdate, ClientError> {
    if !client.has_capability(capabilities::BROWSER_TABS) {
        return Ok(StoreUpdate::BrowserTabsWorkspace {
            workspace_id: workspace_id.to_owned(),
            list: BrowserList::default(),
        });
    }
    match client
        .browser_list(&BrowserListParams {
            workspace: Some(workspace_id.to_owned()),
        })
        .await
    {
        Ok(list) => Ok(StoreUpdate::BrowserTabsWorkspace {
            workspace_id: workspace_id.to_owned(),
            list,
        }),
        Err(ClientError::Remote(body)) if body.code == codes::WORKSPACE_NOT_FOUND => {
            Ok(StoreUpdate::BrowserTabsWorkspace {
                workspace_id: workspace_id.to_owned(),
                list: BrowserList::default(),
            })
        }
        Err(error) => Err(error),
    }
}

impl ServiceHandle {
    /// `browser.open`: opens a browser tab or worktree localhost preview (capability `browser-tabs/1`).
    pub async fn browser_open(&self, params: BrowserOpenParams) -> Result<BrowserTab, Refusal> {
        self.ask(|reply| Command::Browser(BrowserCommand::Open { params, reply }))
            .await
    }

    /// `browser.list`: lists browser tabs for one workspace or across workspaces.
    pub async fn browser_list(&self, params: BrowserListParams) -> Result<BrowserList, Refusal> {
        self.ask(|reply| Command::Browser(BrowserCommand::List { params, reply }))
            .await
    }

    /// `browser.switch`: switches the active browser tab in its workspace.
    pub async fn browser_switch(&self, params: BrowserSwitchParams) -> Result<BrowserTab, Refusal> {
        self.ask(|reply| Command::Browser(BrowserCommand::Switch { params, reply }))
            .await
    }

    /// `browser.close`: closes a browser tab in its workspace.
    pub async fn browser_close(
        &self,
        params: BrowserCloseParams,
    ) -> Result<BrowserClosed, Refusal> {
        self.ask(|reply| Command::Browser(BrowserCommand::Close { params, reply }))
            .await
    }
}
