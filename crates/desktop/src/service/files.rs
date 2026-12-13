//! Workspace file listing, search, read, write, and fast code completion calls
//! (`files/1`, `file-search/1`, decisions 0136, 0185).

use massorca_client::Client;
use massorca_protocol::methods::files::{
    self, FileComplete, FileCompleteParams, FileList, FileListParams, FileRead, FileReadParams,
    FileSearch, FileSearchParams, FileWrite, FileWriteParams,
};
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
    Read {
        params: FileReadParams,
        reply: oneshot::Sender<Result<FileRead, Refusal>>,
    },
    Write {
        params: FileWriteParams,
        reply: oneshot::Sender<Result<FileWrite, Refusal>>,
    },
    Complete {
        params: FileCompleteParams,
        reply: oneshot::Sender<Result<FileComplete, Refusal>>,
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
            FileCommand::Read { params, reply } => {
                let result = client
                    .file_read(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            FileCommand::Write { params, reply } => {
                let result = client
                    .call(files::WRITE, &params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(result);
            }
            FileCommand::Complete { params, reply } => {
                let result = client
                    .call(files::COMPLETE, &params)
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
        FileCommand::Read { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Write { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
        FileCommand::Complete { reply, .. } => {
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

    /// `file.read`: reads a workspace file's bytes (capability `files/1`).
    pub async fn file_read(&self, params: FileReadParams) -> Result<FileRead, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Read { params, reply }))
            .await
    }

    /// `file.write`: writes UTF-8 text atomically to a workspace file (capability `files/1`).
    pub async fn file_write(&self, params: FileWriteParams) -> Result<FileWrite, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Write { params, reply }))
            .await
    }

    /// `file.complete`: requests a fast inline code completion using a lightweight agent model.
    pub async fn file_complete(&self, params: FileCompleteParams) -> Result<FileComplete, Refusal> {
        self.ask(|reply| Command::Files(FileCommand::Complete { params, reply }))
            .await
    }
}
