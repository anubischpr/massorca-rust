//! Typed helpers over the `files/1` methods (decision 0136). Each is refused before anything is sent when the service does
//! not offer `files/1`.

use massorca_protocol::capabilities;
use massorca_protocol::codes;
use massorca_protocol::methods::files::{
    self, FileList, FileListParams, FileRead, FileReadParams, FileReadRecordedParams,
};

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

    /// `file.read_recorded` (REM-27): a file a chat's journal records as written. A host without the capability, or one
    /// whose build answers `method.not_found`, is reported as too old; nothing is sent to a host that lacks the capability.
    pub async fn file_read_recorded(
        &self,
        params: &FileReadRecordedParams,
    ) -> Result<FileRead, ClientError> {
        let what = files::READ_RECORDED;
        if !self.has_capability(capabilities::FILES_RECORDED) {
            return Err(ClientError::HostTooOld {
                what: what.to_owned(),
            });
        }
        match self.call(what, params).await {
            Err(ClientError::Remote(body)) if body.code == codes::METHOD_NOT_FOUND => {
                Err(ClientError::HostTooOld {
                    what: what.to_owned(),
                })
            }
            other => other,
        }
    }
}
