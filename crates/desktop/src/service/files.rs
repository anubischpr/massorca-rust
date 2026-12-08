//! Workspace file listing, reading, search, and file/diff tab calls (`files/1`,
//! `file-search/1`, `file-tabs/1`, decisions 0136, 0185, 0254).

use massorca_client::{Client, ClientError};
use massorca_protocol::methods::files::{
    FileDiffTabParams, FileList, FileListParams, FileOpenParams, FileRead, FileReadParams,
    FileSearch, FileSearchParams, FileTab, FileTabsList, FileTabsParams,
};
use massorca_protocol::{capabilities, codes};
use tokio::sync::{mpsc, oneshot};

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;
use super::update::StoreUpdate;

/// One `file.*` call, answered on its oneshot with the service's answer or the reason it was refused.
#[derive(Debug)]
pub(crate) enum FileCommand {
    List {
        params: FileListParams,
        reply: oneshot::Sender<Result<FileList, Refusal>>,
    },
    Read {
        params: FileReadParams,
        reply: oneshot::Sender<Result<FileRead, Refusal>>,
    },
    Search {
        params: FileSearchParams,
        reply: oneshot::Sender<Result<FileSearch, Refusal>>,
    },
    Open {
        params: FileOpenParams,
        reply: oneshot::Sender<Result<FileTab, Refusal>>,
    },
    Diff {
        params: FileDiffTabParams,
        reply: oneshot::Sender<Result<FileTab, Refusal>>,
    },
    Tabs {
        params: FileTabsParams,
        reply: oneshot::Sender<Result<FileTabsList, Refusal>>,
    },
}

/// Runs one `file.*` call on its own task.
pub(super) fn spawn_call(
    client: &Client,
    updates: &mpsc::UnboundedSender<StoreUpdate>,
    command: FileCommand,
) {
    let client = client.clone();
    let updates = updates.clone();
    tokio::spawn(async move {
        match command {
            FileCommand::List { params, reply } => {
                let result = client
                    .file_list(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            FileCommand::Read { params, reply } => {
                let result = client
                    .file_read(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            FileCommand::Search { params, reply } => {
                let result = client
                    .file_search(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            FileCommand::Open { params, reply } => {
                let result = client
                    .file_open(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(tab) = &result {
                    let _ = updates.send(StoreUpdate::FileTabChanged(tab.clone()));
                }
                let _ = reply.send(result);
            }
            FileCommand::Diff { params, reply } => {
                let result = client
                    .file_diff(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if let Ok(tab) = &result {
                    let _ = updates.send(StoreUpdate::FileTabChanged(tab.clone()));
                }
                let _ = reply.send(result);
            }
            FileCommand::Tabs { params, reply } => {
                let is_all = params.workspace.is_none();
                let result = client
                    .file_tabs(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                if is_all && let Ok(list) = &result {
                    let _ = updates.send(StoreUpdate::FileTabsResync(list.tabs.clone()));
                }
                let _ = reply.send(result);
            }
        }
    });
}

/// Answers a `file.*` call while the service link is down.
pub(super) fn refuse(command: FileCommand, refusal: Refusal) {
    match command {
        FileCommand::List { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Read { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Search { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Open { reply, .. } | FileCommand::Diff { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Tabs { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

/// Lists every file and diff tab across workspaces on connect. Services without `file-tabs/1`
/// return an empty list without failing the connection.
pub(super) async fn list_all_tabs(client: &Client) -> Result<Vec<FileTab>, ClientError> {
    if !client.has_capability(capabilities::FILE_TABS) {
        return Ok(Vec::new());
    }
    match client.file_tabs(&FileTabsParams::default()).await {
        Ok(list) => Ok(list.tabs),
        Err(ClientError::Remote(_) | ClientError::Protocol(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Refetches one workspace's file and diff tabs after `file.tabs_changed`. A missing workspace
/// clears its tabs cleanly.
pub(super) async fn list_workspace_tabs(
    client: &Client,
    workspace_id: &str,
) -> Result<StoreUpdate, ClientError> {
    if !client.has_capability(capabilities::FILE_TABS) {
        return Ok(StoreUpdate::FileTabsWorkspace {
            workspace_id: workspace_id.to_owned(),
            list: FileTabsList::default(),
        });
    }
    match client
        .file_tabs(&FileTabsParams {
            workspace: Some(workspace_id.to_owned()),
        })
        .await
    {
        Ok(list) => Ok(StoreUpdate::FileTabsWorkspace {
            workspace_id: workspace_id.to_owned(),
            list,
        }),
        Err(ClientError::Remote(body)) if body.code == codes::WORKSPACE_NOT_FOUND => {
            Ok(StoreUpdate::FileTabsWorkspace {
                workspace_id: workspace_id.to_owned(),
                list: FileTabsList::default(),
            })
        }
        Err(error) => Err(error),
    }
}

impl ServiceHandle {
    /// `file.list`: lists a workspace directory (capability `files/1`).
    pub async fn file_list(&self, params: FileListParams) -> Result<FileList, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::List { params, reply }))
            .await
    }

    /// `file.read`: reads a workspace file (capability `files/1`).
    pub async fn file_read(&self, params: FileReadParams) -> Result<FileRead, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Read { params, reply }))
            .await
    }

    /// `file.search`: searches workspace files and directories (capability `file-search/1`).
    pub async fn file_search(&self, params: FileSearchParams) -> Result<FileSearch, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Search { params, reply }))
            .await
    }

    /// `file.open`: opens or focuses a workspace file tab (capability `file-tabs/1`).
    pub async fn file_open(&self, params: FileOpenParams) -> Result<FileTab, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Open { params, reply }))
            .await
    }

    /// `file.diff`: opens or focuses a workspace file diff tab (capability `file-tabs/1`).
    pub async fn file_diff(&self, params: FileDiffTabParams) -> Result<FileTab, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Diff { params, reply }))
            .await
    }

    /// `file.tabs`: lists open file and diff tabs (capability `file-tabs/1`).
    pub async fn file_tabs(&self, params: FileTabsParams) -> Result<FileTabsList, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Tabs { params, reply }))
            .await
    }
}
