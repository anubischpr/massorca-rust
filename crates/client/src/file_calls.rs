//! Typed helpers over the `files/1` methods (decision 0136). Each is refused before anything is sent when the service does
//! not offer `files/1`.

use massorca_protocol::capabilities;
use massorca_protocol::methods::files::{self, FileList, FileListParams, FileRead, FileReadParams};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    fn require_files(&self, method: &str) -> Result<(), ClientError> {
        if self.has_capability(capabilities::FILES) {
            return Ok(());
        }
        Err(ClientError::CapabilityMissing {
            what: method.to_owned(),
            capability: capabilities::FILES.to_owned(),
        })
    }

    /// `file.list`: a directory of a workspace, sorted by name.
    pub async fn file_list(&self, params: &FileListParams) -> Result<FileList, ClientError> {
        self.require_files(files::LIST)?;
        self.call(files::LIST, params).await
    }

    /// `file.read`: a workspace file's bytes, whole or a range.
    pub async fn file_read(&self, params: &FileReadParams) -> Result<FileRead, ClientError> {
        self.require_files(files::READ)?;
        self.call(files::READ, params).await
    }
}
