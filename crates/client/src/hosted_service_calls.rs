//! Typed helpers over the `services/1` methods (SKL-35). The token travels in `connect` only and no answer carries it.

use massorca_protocol::methods::hosted_services::{
    self, GhAccountsParams, GhAccountsStatus, GhSwitchParams, ServiceConnect, ServiceList,
    ServiceName, ServiceStatus, ServiceStatusParams,
};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// `marketplace.service.status`: one service, or every one.
    pub async fn hosted_service_status(
        &self,
        params: &ServiceStatusParams,
    ) -> Result<ServiceList, ClientError> {
        self.call(hosted_services::STATUS, params).await
    }

    /// `marketplace.service.connect`: stores the token on the host, or signs `glab` in with it.
    pub async fn hosted_service_connect(
        &self,
        params: &ServiceConnect,
    ) -> Result<ServiceStatus, ClientError> {
        self.call(hosted_services::CONNECT, params).await
    }

    /// `marketplace.service.disconnect`: deletes what MassOrca stored for the service.
    pub async fn hosted_service_disconnect(
        &self,
        params: &ServiceName,
    ) -> Result<ServiceStatus, ClientError> {
        self.call(hosted_services::DISCONNECT, params).await
    }

    /// `marketplace.service.gh_accounts`: lists all GitHub CLI accounts on the host.
    pub async fn hosted_service_gh_accounts(
        &self,
        params: &GhAccountsParams,
    ) -> Result<GhAccountsStatus, ClientError> {
        self.call(hosted_services::GH_ACCOUNTS, params).await
    }

    /// `marketplace.service.gh_switch`: switches the active GitHub CLI account on the host.
    pub async fn hosted_service_gh_switch(
        &self,
        params: &GhSwitchParams,
    ) -> Result<GhAccountsStatus, ClientError> {
        self.call(hosted_services::GH_SWITCH, params).await
    }
}
