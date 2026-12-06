//! `marketplace.catalog.audit` (SKL-43): every Marketplace row on this host, read only, for developers and QA. The server
//! fills these types from `core-extensions`' audit through serde, so the wire shape follows the rows it reports.

use serde::{Deserialize, Serialize};

/// `marketplace.catalog.audit`: takes no params.
pub const CATALOG_AUDIT: &str = "marketplace.catalog.audit";

/// Result of `marketplace.catalog.audit`: the catalogue entries, then the installed packages the catalogue does not list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogAudit {
    pub rows: Vec<CatalogAuditRow>,
}

impl CatalogAudit {
    /// The rows whose page does not open.
    pub fn blocked(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| matches!(row.page, CatalogAuditPage::Blocked { .. }))
            .count()
    }
}

/// One catalogue entry or installed package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogAuditRow {
    pub id: String,
    /// `None` when the page does not open.
    pub name: Option<String>,
    /// The listing's category, such as `agents` or `tools`. `None` when the page does not open.
    pub kind: Option<String>,
    pub installed: bool,
    pub page: CatalogAuditPage,
    /// The nine parts of the item page in order; empty when the page does not open.
    #[serde(default)]
    pub sections: Vec<CatalogAuditSection>,
    /// `None` when the page does not open.
    pub source: Option<CatalogAuditSource>,
    /// What the row needs from outside MassOrca.
    #[serde(default)]
    pub external_dependencies: Vec<String>,
    /// Where the row's state is recorded.
    pub provenance: String,
}

/// Whether the item page opens, and why not when it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CatalogAuditPage {
    Opens,
    Blocked { code: String, reason: String },
}

/// One part of the item page: whether it applies to the item, and why not when it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogAuditSection {
    pub part: String,
    pub applies: bool,
    pub reason: Option<String>,
}

/// Whether the row depends only on MassOrca, or on something outside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogAuditSource {
    Native,
    External,
}
