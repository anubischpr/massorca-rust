//! Typed helpers over the `files/1` methods (decision 0136) and `file-search/1` (decision 0185). Each is refused before
//! anything is sent when the service does not offer its capability.

use massorca_protocol::capabilities;
use massorca_protocol::codes;
use massorca_protocol::methods::files::{
    self, FileDiffTabParams, FileList, FileListParams, FileOpenParams, FileRead, FileReadParams,
    FileReadRecordedParams, FileSearch, FileSearchParams, FileTab, FileTabsList, FileTabsParams,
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

    /// `file.read_recorded` (REM-27): a file a chat's journal records as written. A host without the capability, or one
    /// whose build answers `method.not_found`, is reported as too old; nothing is sent to a host that lacks the capability.
    pub async fn file_read_recorded(
        &self,
        params: &FileReadRecordedParams,
    ) -> Result<FileRead, ClientError> {
        let what = files::READ_RECORDED;
        self.require_file_capability(capabilities::FILES_RECORDED, what)
            .map_err(|_| ClientError::HostTooOld {
                what: what.to_owned(),
            })?;
        match self.call(what, params).await {
            Err(ClientError::Remote(body)) if body.code == codes::METHOD_NOT_FOUND => {
                Err(ClientError::HostTooOld {
                    what: what.to_owned(),
                })
            }
            other => other,
        }
    }

    /// `file.search`: a workspace's files and folders whose name or path holds the query, best first.
    pub async fn file_search(&self, params: &FileSearchParams) -> Result<FileSearch, ClientError> {
        self.require_file_capability(capabilities::FILE_SEARCH, files::SEARCH)?;
        self.call(files::SEARCH, params).await
    }

    /// `file.open`: opens or updates a workspace file tab (capability `file-tabs/1`, decision 0254).
    pub async fn file_open(&self, params: &FileOpenParams) -> Result<FileTab, ClientError> {
        self.require_file_capability(capabilities::FILE_TABS, files::OPEN)?;
        self.call(files::OPEN, params).await
    }

    /// `file.diff`: opens or updates a workspace file diff tab (capability `file-tabs/1`, decision 0254).
    pub async fn file_diff(&self, params: &FileDiffTabParams) -> Result<FileTab, ClientError> {
        self.require_file_capability(capabilities::FILE_TABS, files::DIFF)?;
        self.call(files::DIFF, params).await
    }

    /// `file.tabs`: lists open file and diff tabs for a workspace or across workspaces (capability `file-tabs/1`, decision 0254).
    pub async fn file_tabs(&self, params: &FileTabsParams) -> Result<FileTabsList, ClientError> {
        self.require_file_capability(capabilities::FILE_TABS, files::TABS)?;
        self.call(files::TABS, params).await
    }
}
