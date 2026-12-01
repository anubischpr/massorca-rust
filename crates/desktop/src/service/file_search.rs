//! `file.search` for the composer's `@` menu: a workspace's files and folders whose name or path holds the query, best
//! first. A host without `file-search/1` refuses it, and the menu then offers no file rows.

use massorca_client::Client;
use massorca_protocol::methods::files::{FileSearch, FileSearchParams};
use tokio::sync::oneshot;

use super::bridge::{Command, ServiceHandle};
use super::refusal::Refusal;

/// A file search, answered on its oneshot.
#[derive(Debug)]
pub(crate) enum FileSearchCommand {
    /// The workspace's files and folders for a query.
    Search {
        params: FileSearchParams,
        reply: oneshot::Sender<Result<FileSearch, Refusal>>,
    },
}

impl ServiceHandle {
    /// `file.search`: a workspace's files and folders whose name or path holds the query, best first.
    pub async fn file_search(&self, params: FileSearchParams) -> Result<FileSearch, Refusal> {
        self.ask(|reply| Command::FileSearch(FileSearchCommand::Search { params, reply }))
            .await
    }
}

/// Runs a file search on the client and sends its answer on the command's oneshot.
pub(super) fn spawn_call(client: &Client, command: FileSearchCommand) {
    let client = client.clone();
    tokio::spawn(async move {
        match command {
            FileSearchCommand::Search { params, reply } => {
                let answer = client
                    .file_search(&params)
                    .await
                    .map_err(|error| Refusal::from(&error));
                let _ = reply.send(answer);
            }
        }
    });
}

/// Refuses a file search the bridge cannot run.
pub(super) fn refuse(command: FileSearchCommand, refusal: Refusal) {
    match command {
        FileSearchCommand::Search { reply, .. } => {
            let _ = reply.send(Err(refusal));
        }
    }
}
