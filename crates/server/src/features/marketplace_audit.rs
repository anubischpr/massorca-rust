//! `marketplace.catalog.audit` (capability `marketplace-audit/1`, SKL-43): every Marketplace row on this host, read only.
//! The rows come from `core-extensions`' audit, which runs on the blocking pool; this module converts them to the wire
//! types and names a failure with its protocol code.

pub(super) mod commands;

use std::sync::Arc;

use massorca_core_extensions::Error;
use massorca_core_extensions::catalogue_audit::audit;
use massorca_protocol::methods::marketplace_audit::{self, CatalogAudit};
use massorca_protocol::{ErrorBody, capabilities, codes};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::context::{Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::NoParams;
use crate::owner::Owner;
use crate::permission::{Permission, authorize};
use crate::registry::RegistrationHandle;

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    let methods = &registries.methods;
    let cap = capabilities::MARKETPLACE_AUDIT;
    Ok(vec![
        registries.capabilities.register(cap, Owner::Core)?,
        methods.register(
            Owner::Core,
            marketplace_audit::CATALOG_AUDIT,
            cap,
            Permission::Read,
            catalog_audit,
        )?,
    ])
}

async fn catalog_audit(ctx: RequestCtx, _params: NoParams) -> Result<CatalogAudit, ErrorBody> {
    let may_see_paths = may_see_host_paths(&ctx);
    let extensions = Arc::clone(&ctx.state.extensions);
    // Counted until it returns, so the profile lock outlives an install that runs at the same time.
    let report = match ctx
        .state
        .activity
        .blocking(move || audit(&extensions))
        .await
    {
        Ok(result) => result.map_err(|error| refusal(error, may_see_paths))?,
        Err(error) => {
            return Err(ErrorBody::new(
                codes::INTERNAL,
                format!("the catalogue audit task failed: {error}"),
            ));
        }
    };
    wire(&report)
}

/// Only a host administrator sees host paths in a failure; anyone else gets the code and a fixed sentence.
fn refusal(error: Error, may_see_host_paths: bool) -> ErrorBody {
    let message = if may_see_host_paths {
        error.to_string()
    } else {
        "the Marketplace catalogue could not be read on this host".to_owned()
    };
    ErrorBody::new(error.code(), message)
}

fn may_see_host_paths(ctx: &RequestCtx) -> bool {
    authorize(&ctx.principal, Permission::HostAdmin).is_ok()
}

/// Converts a core row set into its wire type through serde, so the two shapes cannot drift apart silently.
fn wire<T: Serialize, R: DeserializeOwned>(view: &T) -> Result<R, ErrorBody> {
    let value = serde_json::to_value(view)
        .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))?;
    serde_json::from_value(value)
        .map_err(|error| ErrorBody::new(codes::INTERNAL, error.to_string()))
}

#[cfg(test)]
mod tests {
    use massorca_core_extensions::catalogue_audit::{
        AuditPage, AuditReport, AuditRow, AuditSection, AuditSource,
    };
    use massorca_protocol::methods::marketplace_audit::{
        CatalogAudit, CatalogAuditPage, CatalogAuditSection, CatalogAuditSource,
    };

    use super::wire;

    #[test]
    fn the_wire_rows_keep_the_fields_of_the_audit_rows() {
        let report = AuditReport {
            rows: vec![
                AuditRow {
                    id: "acme.kit".to_owned(),
                    name: Some("Kit".to_owned()),
                    kind: Some("agents".to_owned()),
                    installed: true,
                    page: AuditPage::Opens,
                    sections: vec![AuditSection {
                        part: "Logo",
                        applies: true,
                        reason: None,
                    }],
                    source: Some(AuditSource::External),
                    external_dependencies: vec!["kit on the host".to_owned()],
                    provenance: "installed from a folder",
                },
                AuditRow {
                    id: "acme.gone".to_owned(),
                    name: None,
                    kind: None,
                    installed: false,
                    page: AuditPage::Blocked {
                        code: "extension.not_found".to_owned(),
                        reason: "why",
                    },
                    sections: Vec::new(),
                    source: None,
                    external_dependencies: Vec::new(),
                    provenance: "built-in catalogue",
                },
            ],
        };
        let converted: CatalogAudit = wire(&report).expect("the rows convert");
        assert_eq!(converted.blocked(), 1);
        let kit = &converted.rows[0];
        assert_eq!(kit.kind.as_deref(), Some("agents"));
        assert_eq!(kit.source, Some(CatalogAuditSource::External));
        assert_eq!(
            kit.sections,
            [CatalogAuditSection {
                part: "Logo".to_owned(),
                applies: true,
                reason: None,
            }]
        );
        let gone = &converted.rows[1];
        assert_eq!(
            gone.page,
            CatalogAuditPage::Blocked {
                code: "extension.not_found".to_owned(),
                reason: "why".to_owned(),
            }
        );
        assert_eq!(gone.source, None);
    }
}
