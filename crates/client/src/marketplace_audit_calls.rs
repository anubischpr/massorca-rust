//! Typed helper over `marketplace.catalog.audit` (SKL-43), which reads only.

use massorca_protocol::methods::marketplace_audit::{self, CatalogAudit};

use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// `marketplace.catalog.audit`: every Marketplace row on the host, with whether its page opens and what it needs.
    pub async fn marketplace_catalog_audit(&self) -> Result<CatalogAudit, ClientError> {
        self.call(marketplace_audit::CATALOG_AUDIT, &()).await
    }
}
