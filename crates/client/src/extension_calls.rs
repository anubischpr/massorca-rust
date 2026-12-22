//! Typed helpers over the `extensions/1` methods (decision 0062).

use massorca_protocol::capabilities;
use massorca_protocol::methods::extensions::{
    self, ExtensionAsset, ExtensionAssetParams, ExtensionEnabled, ExtensionInspectParams,
    ExtensionInstallParams, ExtensionInstalled, ExtensionItem, ExtensionList, ExtensionLog,
    ExtensionRef, ExtensionRemoveParams, ExtensionRemoved, ExtensionReview,
    ExtensionRollbackParams, ExtensionSetEnabledParams, ExtensionSettingValue, ExtensionSettings,
    ExtensionSettingsSetParams, ExtensionUpdateParams, GitCancelParams, GitCancelResult,
    GitInspectParams, GitInspectResult, GitInstallExtensionParams, GitInstallSkillsParams,
    GitInstallSkillsResult, ProgramReinstallParams, ProgramReinstallReview, ProgramReinstalled,
    ProgramUpdateParams, ProgramUpdateReview, ProgramUpdated, ProgramUpdatesCheckParams,
    ProgramUpdatesCheckResult,
};

use massorca_protocol::methods::extension_points::{self, ExtensionPointsList};

use crate::client::Client;
use crate::error::ClientError;
use crate::typed_calls::require_offered;

impl Client {
    /// `extensions.list`: the installed packages, in install order.
    pub async fn extension_list(&self) -> Result<ExtensionList, ClientError> {
        self.call(extensions::LIST, &()).await
    }

    /// `extensions.points`: what each owner registered on the tool, skill, view, theme and status-rule points (0153).
    pub async fn extension_points(&self) -> Result<ExtensionPointsList, ClientError> {
        self.call(extension_points::POINTS, &()).await
    }

    /// `extensions.get`: one item, installed or from the catalogue.
    pub async fn extension_get(&self, id: &str) -> Result<ExtensionItem, ClientError> {
        let params = ExtensionRef { id: id.to_owned() };
        self.call(extensions::GET, &params).await
    }

    /// `extensions.catalogue`: the built-in catalogue with each entry's state.
    pub async fn extension_catalogue(&self) -> Result<ExtensionList, ClientError> {
        self.call(extensions::CATALOGUE, &()).await
    }

    /// `extensions.inspect`: the review of a package source. Changes nothing.
    pub async fn extension_inspect(&self, source: &str) -> Result<ExtensionReview, ClientError> {
        let params = ExtensionInspectParams {
            source: source.to_owned(),
        };
        self.call(extensions::INSPECT, &params).await
    }

    /// `extensions.asset`: a listed image of an item, base64.
    pub async fn extension_asset(
        &self,
        params: &ExtensionAssetParams,
    ) -> Result<ExtensionAsset, ClientError> {
        self.call(extensions::ASSET, params).await
    }

    /// `extensions.install`: installs a package after its review was accepted. May run a vendor installer.
    pub async fn extension_install(
        &self,
        params: &ExtensionInstallParams,
    ) -> Result<ExtensionInstalled, ClientError> {
        self.call(extensions::INSTALL, params).await
    }

    /// `extensions.set_enabled`: enables or disables an installed package.
    pub async fn extension_set_enabled(
        &self,
        params: &ExtensionSetEnabledParams,
    ) -> Result<ExtensionEnabled, ClientError> {
        self.call(extensions::SET_ENABLED, params).await
    }

    /// `extensions.update`: brings an installed package up to date in place, after its new review was accepted.
    pub async fn extension_update(
        &self,
        params: &ExtensionUpdateParams,
    ) -> Result<ExtensionInstalled, ClientError> {
        self.call(extensions::UPDATE, params).await
    }

    /// `extensions.rollback`: restores the version an update replaced. Runs no vendor command.
    pub async fn extension_rollback(
        &self,
        params: &ExtensionRollbackParams,
    ) -> Result<ExtensionInstalled, ClientError> {
        self.call(extensions::ROLLBACK, params).await
    }

    /// `extensions.program_update_review`: what updating a host program would run (decision 0151). Changes nothing.
    pub async fn extension_program_update_review(
        &self,
        id: &str,
        program: &str,
    ) -> Result<ProgramUpdateReview, ClientError> {
        let params = ProgramUpdateParams {
            id: id.to_owned(),
            program: program.to_owned(),
            consent: None,
            agent_token: None,
        };
        self.call(extensions::PROGRAM_UPDATE_REVIEW, &params).await
    }

    /// `extensions.program_update`: runs the reviewed vendor update of a host program the package installed.
    pub async fn extension_program_update(
        &self,
        params: &ProgramUpdateParams,
    ) -> Result<ProgramUpdated, ClientError> {
        self.call(extensions::PROGRAM_UPDATE, params).await
    }

    /// `extensions.program_updates.check`: checks installed vs. latest versions of host programs and agent CLIs
    /// (decision 0265).
    pub async fn extension_program_updates_check(
        &self,
        params: &ProgramUpdatesCheckParams,
    ) -> Result<ProgramUpdatesCheckResult, ClientError> {
        require_offered(
            self.has_capability(capabilities::EXTENSIONS_PROGRAM_UPDATES),
            capabilities::EXTENSIONS_PROGRAM_UPDATES,
            extensions::PROGRAM_UPDATES_CHECK,
        )?;
        self.call(extensions::PROGRAM_UPDATES_CHECK, params).await
    }

    /// `extensions.program_reinstall_review`: what reinstalling a host program would run (decision 0155). Changes nothing.
    pub async fn extension_program_reinstall_review(
        &self,
        id: &str,
        program: &str,
    ) -> Result<ProgramReinstallReview, ClientError> {
        let params = ProgramReinstallParams {
            id: id.to_owned(),
            program: program.to_owned(),
            consent: None,
            agent_token: None,
        };
        self.call(extensions::PROGRAM_REINSTALL_REVIEW, &params)
            .await
    }

    /// `extensions.program_reinstall`: runs the reviewed vendor commands of a host program the package installed.
    pub async fn extension_program_reinstall(
        &self,
        params: &ProgramReinstallParams,
    ) -> Result<ProgramReinstalled, ClientError> {
        self.call(extensions::PROGRAM_REINSTALL, params).await
    }

    /// `extensions.log`: the recent runs of a package, oldest first.
    pub async fn extension_log(&self, id: &str) -> Result<ExtensionLog, ClientError> {
        let params = ExtensionRef { id: id.to_owned() };
        self.call(extensions::LOG, &params).await
    }

    /// `extensions.remove`: removes a package. May run a vendor uninstaller.
    pub async fn extension_remove(
        &self,
        params: &ExtensionRemoveParams,
    ) -> Result<ExtensionRemoved, ClientError> {
        self.call(extensions::REMOVE, params).await
    }

    /// `extensions.settings.get`: declared settings and current values for an installed package.
    pub async fn extension_settings_get(&self, id: &str) -> Result<ExtensionSettings, ClientError> {
        require_offered(
            self.has_capability(capabilities::EXTENSION_SETTINGS),
            capabilities::EXTENSION_SETTINGS,
            extensions::SETTINGS_GET,
        )?;
        let params = ExtensionRef { id: id.to_owned() };
        self.call(extensions::SETTINGS_GET, &params).await
    }

    /// `extensions.settings.set`: validates and persists one setting value for an installed package.
    pub async fn extension_settings_set(
        &self,
        params: &ExtensionSettingsSetParams,
    ) -> Result<ExtensionSettingValue, ClientError> {
        require_offered(
            self.has_capability(capabilities::EXTENSION_SETTINGS),
            capabilities::EXTENSION_SETTINGS,
            extensions::SETTINGS_SET,
        )?;
        self.call(extensions::SETTINGS_SET, params).await
    }

    /// `extensions.git_inspect`: clones an HTTPS Git repository into staging and detects extension or skills.
    pub async fn extension_git_inspect(&self, url: &str) -> Result<GitInspectResult, ClientError> {
        let params = GitInspectParams {
            url: url.to_owned(),
        };
        self.call(extensions::GIT_INSPECT, &params).await
    }

    /// `extensions.git_install_extension`: installs a staged git extension checkout and removes staging.
    pub async fn extension_git_install_extension(
        &self,
        params: &GitInstallExtensionParams,
    ) -> Result<ExtensionInstalled, ClientError> {
        self.call(extensions::GIT_INSTALL_EXTENSION, params).await
    }

    /// `extensions.git_install_skills`: places selected staged git skills via the placement engine.
    pub async fn extension_git_install_skills(
        &self,
        params: &GitInstallSkillsParams,
    ) -> Result<GitInstallSkillsResult, ClientError> {
        self.call(extensions::GIT_INSTALL_SKILLS, params).await
    }

    /// `extensions.git_cancel`: deletes a staged git checkout when the user cancels review.
    pub async fn extension_git_cancel(
        &self,
        staging_id: &str,
    ) -> Result<GitCancelResult, ClientError> {
        let params = GitCancelParams {
            staging_id: staging_id.to_owned(),
        };
        self.call(extensions::GIT_CANCEL, &params).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_updates_check_requires_extensions_program_updates_capability() {
        let refused = require_offered(
            false,
            capabilities::EXTENSIONS_PROGRAM_UPDATES,
            extensions::PROGRAM_UPDATES_CHECK,
        )
        .expect_err("refused without capability");
        match refused {
            ClientError::CapabilityMissing { what, capability } => {
                assert_eq!(what, extensions::PROGRAM_UPDATES_CHECK);
                assert_eq!(capability, capabilities::EXTENSIONS_PROGRAM_UPDATES);
            }
            other => panic!("unexpected refusal: {other}"),
        }
        assert!(
            require_offered(
                true,
                capabilities::EXTENSIONS_PROGRAM_UPDATES,
                extensions::PROGRAM_UPDATES_CHECK,
            )
            .is_ok()
        );
    }
}
