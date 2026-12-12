//! Typed helpers over the `projects/1` update, folder, and component override methods.

use massorca_protocol::capabilities;
use massorca_protocol::methods::projects::{
    self, Project, ProjectComponentOverride, ProjectComponentOverrideList,
    ProjectComponentSetParams, ProjectFolder, ProjectFolderAddParams, ProjectFolderList,
    ProjectFolderRemoveParams, ProjectRef, ProjectUpdateParams,
};

use crate::client::Client;
use crate::error::ClientError;
use crate::typed_calls::require_offered;

impl Client {
    /// `project.update`: renames a project and/or updates, clears, or refreshes its icon.
    pub async fn project_update(
        &self,
        params: &ProjectUpdateParams,
    ) -> Result<Project, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECT_UPDATE),
            capabilities::PROJECT_UPDATE,
            projects::UPDATE,
        )?;
        self.call(projects::UPDATE, params).await
    }

    /// `project.folders.list`: additional local or paired-host folders attached to a project.
    pub async fn project_folders_list(
        &self,
        params: &ProjectRef,
    ) -> Result<ProjectFolderList, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECTS),
            capabilities::PROJECTS,
            projects::FOLDERS_LIST,
        )?;
        self.call(projects::FOLDERS_LIST, params).await
    }

    /// `project.folders.add`: attaches an additional local or paired-host folder to a project.
    pub async fn project_folders_add(
        &self,
        params: &ProjectFolderAddParams,
    ) -> Result<ProjectFolder, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECTS),
            capabilities::PROJECTS,
            projects::FOLDERS_ADD,
        )?;
        self.call(projects::FOLDERS_ADD, params).await
    }

    /// `project.folders.remove`: detaches an additional folder from a project.
    pub async fn project_folders_remove(
        &self,
        params: &ProjectFolderRemoveParams,
    ) -> Result<ProjectFolderList, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECTS),
            capabilities::PROJECTS,
            projects::FOLDERS_REMOVE,
        )?;
        self.call(projects::FOLDERS_REMOVE, params).await
    }

    /// `project.components.list`: per-project Marketplace component overrides for a project.
    pub async fn project_components_list(
        &self,
        params: &ProjectRef,
    ) -> Result<ProjectComponentOverrideList, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECTS),
            capabilities::PROJECTS,
            projects::COMPONENTS_LIST,
        )?;
        self.call(projects::COMPONENTS_LIST, params).await
    }

    /// `project.components.set`: sets or updates a per-project Marketplace component override.
    pub async fn project_components_set(
        &self,
        params: &ProjectComponentSetParams,
    ) -> Result<ProjectComponentOverride, ClientError> {
        require_offered(
            self.has_capability(capabilities::PROJECTS),
            capabilities::PROJECTS,
            projects::COMPONENTS_SET,
        )?;
        self.call(projects::COMPONENTS_SET, params).await
    }
}
