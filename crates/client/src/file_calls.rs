//! Typed helpers over the `files/1` methods (decision 0136) and `file-search/1` (decision 0185). Each is refused before
//! anything is sent when the service does not offer its capability.

use massorca_protocol::capabilities;
use massorca_protocol::methods::files::{
    self, FileList, FileListParams, FileRead, FileReadParams, FileSearch, FileSearchParams,
};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    fn require_file_capability(&self, capability: &str, method: &str) -> Result<(), ClientError> {
        if self.has_capability(capability) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: method.to_owned(),
            capability: capability.to_owned(),
        })
    }

    /// `file.list`: a directory of a workspace, sorted by name.
    pub async fn file_list(&self, params: &FileListParams) -> Result<FileList, ClientError> {
        self.require_file_capability(capabilities::FILES, files::LIST)?;
        self.call(files::LIST, params).await
    }

    /// `file.read`: a workspace file's bytes, whole or a range.
    pub async fn file_read(&self, params: &FileReadParams) -> Result<FileRead, ClientError> {
        self.require_file_capability(capabilities::FILES, files::READ)?;
        self.call(files::READ, params).await
    }

    /// `file.search`: a workspace's files and folders whose name or path holds the query, best first.
    pub async fn file_search(&self, params: &FileSearchParams) -> Result<FileSearch, ClientError> {
        self.require_file_capability(capabilities::FILE_SEARCH, files::SEARCH)?;
        self.call(files::SEARCH, params).await
    }
}
