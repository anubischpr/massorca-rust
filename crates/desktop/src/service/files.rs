//! Workspace file listing and search calls (`files/1`, `file-search/1`, decisions 0136, 0185),
//! used by the composer `@` mention menu to offer workspace files alongside agents and sessions.

use massorca_client::Client;
use massorca_protocol::methods::files::{FileList, FileListParams, FileSearch, FileSearchParams};
use tokio::sync::oneshot;

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;

/// One `file.*` call, answered on its oneshot with the service's answer or the reason it was refused.
#[derive(Debug)]
pub(crate) enum FileCommand {
    List {
        params: FileListParams,
        reply: oneshot::Sender<Result<FileList, Refusal>>,
    },
    Search {
        params: FileSearchParams,
        reply: oneshot::Sender<Result<FileSearch, Refusal>>,
    },
}

/// Runs one `file.*` call on its own task.
pub(super) fn spawn_call(client: &Client, command: FileCommand) {
    let client = client.clone();
    tokio::spawn(async move {
        match command {
            FileCommand::List { params, reply } => {
                let result = client
                    .file_list(&params)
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
        }
    });
}

/// Answers a `file.*` call while the service link is down.
pub(super) fn refuse(command: FileCommand, refusal: Refusal) {
    match command {
        FileCommand::List { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Search { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}

impl ServiceHandle {
    /// `file.list`: lists a workspace directory (capability `files/1`).
    pub async fn file_list(&self, params: FileListParams) -> Result<FileList, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::List { params, reply }))
            .await
    }

    /// `file.search`: searches workspace files and directories (capability `file-search/1`).
    pub async fn file_search(&self, params: FileSearchParams) -> Result<FileSearch, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Search { params, reply }))
            .await
    }
}
