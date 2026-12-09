//! The Marketplace catalogue audit (SKL-43): one row per catalogue entry and per installed package on this host. A row
//! says whether its item page opens, which of the nine parts apply, and what it needs from outside MassOrca. It reads
//! the catalogue and the lockfile only, and every answer comes from the item data the page itself shows.

use std::collections::BTreeSet;

use serde::Serialize;

use crate::catalogue;
use crate::error::Error;
use crate::item::Item;
use crate::lockfile::SourceKind;
use crate::service::Extensions;

/// The rows of one host: the catalogue entries first, then the installed packages the catalogue does not list.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditReport {
    pub rows: Vec<AuditRow>,
}

impl AuditReport {
    /// The rows whose page does not open.
    pub fn blocked(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| matches!(row.page, AuditPage::Blocked { .. }))
            .count()
    }
}

/// One catalogue entry or installed package.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AuditRow {
    pub id: String,
    /// `None` when the page does not open.
    pub name: Option<String>,
    /// The listing's category: `agents`, `tools`, `skills`, `services`, `themes` or `extensions`.
    pub kind: Option<String>,
    pub installed: bool,
    pub page: AuditPage,
    /// The nine parts of the page in its order; empty when the page does not open.
    pub sections: Vec<AuditSection>,
    /// `None` when the page does not open.
    pub source: Option<AuditSource>,
    /// What the row needs from outside MassOrca: each agent CLI or host program MassOrca did not install, and the
    /// folder or file an installed package came from.
    pub external_dependencies: Vec<String>,
    /// Where the row's state is recorded.
    pub provenance: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuditPage {
    Opens,
    Blocked { code: String, reason: &'static str },
}

/// One part of the item page: whether it applies to the item, and why not when it does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditSection {
    pub part: &'static str,
    pub applies: bool,
    pub reason: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditSource {
    /// Everything the row needs is MassOrca's own.
    Native,
    External,
}

/// The reason a blocked page gives, in one sentence.
const BLOCKED_REASON: &str =
    "Its item page cannot be read on this computer, so its parts and sources are not checked.";

/// Audits every catalogue entry, then every installed package the catalogue does not list. Only a lockfile that cannot
/// be read fails the audit; an item whose page cannot be read is a blocked row.
pub fn audit(extensions: &Extensions) -> Result<AuditReport, Error> {
    let installed = extensions.list()?;
    let installed_ids: BTreeSet<&str> = installed.iter().map(|item| item.id.as_str()).collect();
    let built_in = catalogue::entries();
    let built_in_ids: BTreeSet<&str> = built_in.iter().map(|entry| entry.id).collect();
    let mut ids: Vec<(String, Origin)> = built_in
        .iter()
        .map(|entry| (entry.id.to_owned(), Origin::Catalogue))
        .collect();
    ids.extend(
        installed
            .iter()
            .filter(|item| !built_in_ids.contains(item.id.as_str()))
            .map(|item| (item.id.clone(), Origin::Installed)),
    );
    let rows = ids
        .iter()
        .map(|(id, origin)| match extensions.get(id) {
            Ok(item) => row_of(&item),
            Err(error) => blocked_row(id, &error, *origin, installed_ids.contains(id.as_str())),
        })
        .collect();
    Ok(AuditReport { rows })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Catalogue,
    Installed,
}

impl Origin {
    fn provenance(self) -> &'static str {
        match self {
            Origin::Catalogue => "built-in catalogue",
            Origin::Installed => "installed package",
        }
    }
}

fn row_of(item: &Item) -> AuditRow {
    let external_dependencies = external_dependencies(item);
    let source = if external_dependencies.is_empty() {
        AuditSource::Native
    } else {
        AuditSource::External
    };
    AuditRow {
        id: item.id.clone(),
        name: Some(item.name.clone()),
        kind: Some(item.listing.category.to_owned()),
        installed: item.installed.is_some(),
        page: AuditPage::Opens,
        sections: sections_of(item),
        source: Some(source),
        external_dependencies,
        provenance: provenance_of(item),
    }
}

fn blocked_row(id: &str, error: &Error, origin: Origin, installed: bool) -> AuditRow {
    AuditRow {
        id: id.to_owned(),
        name: None,
        kind: None,
        installed,
        page: AuditPage::Blocked {
            code: error.code().to_owned(),
            reason: BLOCKED_REASON,
        },
        sections: Vec::new(),
        source: None,
        external_dependencies: Vec::new(),
        provenance: origin.provenance(),
    }
}

/// The nine parts of the item page in its order, with the rule the desktop page applies to each.
fn sections_of(item: &Item) -> Vec<AuditSection> {
    let has_examples = item
        .listing
        .banner
        .as_ref()
        .is_some_and(|banner| !banner.examples.is_empty());
    let is_agent = item.listing.category == "agents" && !item.agents.is_empty();
    let has_connection = is_agent || item.id == "massorca.gh";
    vec![
        always("Logo"),
        always("Name"),
        always("Host"),
        when(
            "Invocation",
            has_examples,
            "The item has no example prompts, so no invocation banner is shown.",
        ),
        when(
            "Connection",
            has_connection,
            "Only agents connect to accounts, so this item has no connection.",
        ),
        always("Information"),
        always("Settings"),
        when(
            "Advanced Options",
            item.installed.is_some(),
            "Advanced options appear once the item is installed on this computer.",
        ),
        always("Danger Zone"),
    ]
}

fn always(part: &'static str) -> AuditSection {
    AuditSection {
        part,
        applies: true,
        reason: None,
    }
}

/// A part that does not apply to the item says why.
fn when(part: &'static str, applies: bool, reason: &'static str) -> AuditSection {
    AuditSection {
        part,
        applies,
        reason: (!applies).then_some(reason),
    }
}

/// Each agent CLI or host program MassOrca did not install, then the folder or file an installed package came from.
fn external_dependencies(item: &Item) -> Vec<String> {
    let mut found: Vec<String> = item
        .agents
        .iter()
        .chain(&item.programs)
        .filter(|tool| !tool.cli_installed_by_package)
        .map(|tool| format!("{} on the host", tool.id))
        .collect();
    if let Some(info) = &item.installed {
        match info.source.kind {
            SourceKind::Catalogue => {}
            SourceKind::Dir => found.push("the folder it was installed from".to_owned()),
            SourceKind::File => found.push("the file it was installed from".to_owned()),
        }
    }
    found
}

fn provenance_of(item: &Item) -> &'static str {
    match item.installed.as_ref().map(|info| &info.source.kind) {
        None => "built-in catalogue",
        Some(SourceKind::Catalogue) => "built-in catalogue, installed on the host",
        Some(SourceKind::Dir) => "installed from a folder",
        Some(SourceKind::File) => "installed from a file",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::codes;

    #[test]
    fn a_row_whose_page_cannot_be_read_names_its_code_and_has_no_parts() {
        let error = Error::NotFound("acme.gone".to_owned());
        let row = blocked_row("acme.gone", &error, Origin::Installed, true);
        assert_eq!(
            row.page,
            AuditPage::Blocked {
                code: codes::NOT_FOUND.to_owned(),
                reason: BLOCKED_REASON,
            }
        );
        assert!(row.sections.is_empty());
        assert_eq!(row.source, None);
        assert!(row.installed);
        assert_eq!(row.provenance, "installed package");
    }

    #[test]
    fn a_part_that_does_not_apply_says_why() {
        assert_eq!(when("Connection", true, "unused").reason, None);
        let left_out = when("Connection", false, "Only agents connect to accounts.");
        assert!(!left_out.applies);
        assert_eq!(left_out.reason, Some("Only agents connect to accounts."));
    }
}
