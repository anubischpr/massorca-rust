//! The Marketplace catalogue audit (SKL-43): one row per entry and package, its page parts and what it depends on.

use massorca_core_extensions::catalogue_audit::{
    AuditPage, AuditReport, AuditRow, AuditSection, AuditSource, audit,
};
use massorca_core_extensions::source::Source;

use crate::fakes::FakeHost;
use crate::fixture::agent_package;
use crate::service::setup;

const PARTS: [&str; 9] = [
    "Logo",
    "Name",
    "Host",
    "Invocation",
    "Connection",
    "Information",
    "Settings",
    "Advanced Options",
    "Danger Zone",
];

fn row<'a>(report: &'a AuditReport, id: &str) -> &'a AuditRow {
    report
        .rows
        .iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("no row {id}"))
}

fn part<'a>(row: &'a AuditRow, name: &str) -> &'a AuditSection {
    row.sections
        .iter()
        .find(|section| section.part == name)
        .unwrap_or_else(|| panic!("no part {name}"))
}

#[test]
fn every_catalogue_entry_is_a_row_whose_page_opens_with_the_nine_parts_in_order() {
    let s = setup(FakeHost::new());
    let report = audit(&s.service).expect("the audit reads");
    assert_eq!(report.rows.len(), 7, "the seven built-in entries");
    assert_eq!(report.blocked(), 0);
    for row in &report.rows {
        assert_eq!(row.page, AuditPage::Opens, "{}", row.id);
        let parts: Vec<&str> = row.sections.iter().map(|section| section.part).collect();
        assert_eq!(parts, PARTS, "{}", row.id);
        assert!(!row.installed, "{}", row.id);
        assert!(!part(row, "Advanced Options").applies, "{}", row.id);
        assert!(part(row, "Information").applies, "{}", row.id);
        assert_eq!(
            part(row, "Connection").applies,
            row.kind.as_deref() == Some("agents") || row.id == "massorca.gh",
            "only agents and GitHub CLI connect to accounts: {}",
            row.id
        );
        assert_eq!(row.provenance, "built-in catalogue", "{}", row.id);
    }
}

#[test]
fn a_built_in_agent_depends_on_its_cli_until_the_package_installs_it() {
    let s = setup(FakeHost::new());
    let before = audit(&s.service).expect("the audit reads");
    let claude = row(&before, "massorca.claude");
    assert_eq!(claude.source, Some(AuditSource::External));
    assert!(
        claude
            .external_dependencies
            .first()
            .is_some_and(|dependency| dependency.ends_with(" on the host")),
        "{:?}",
        claude.external_dependencies
    );

    s.install(&Source::Catalogue("massorca.claude".to_owned()), true)
        .expect("installs");
    let after = audit(&s.service).expect("the audit reads");
    let claude = row(&after, "massorca.claude");
    assert!(claude.installed);
    assert_eq!(claude.source, Some(AuditSource::Native));
    assert!(claude.external_dependencies.is_empty());
    assert!(part(claude, "Advanced Options").applies);
    assert!(part(claude, "Connection").applies);
    assert_eq!(
        claude.provenance,
        "built-in catalogue, installed on the host"
    );
}

#[test]
fn an_installed_folder_package_gets_its_own_row_and_depends_on_its_folder() {
    let s = setup(FakeHost::new().with_program("kit"));
    let source = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&source, false).expect("installs");
    let report = audit(&s.service).expect("the audit reads");
    assert_eq!(
        report.rows.len(),
        8,
        "the seven entries and the folder package"
    );
    let kit = row(&report, "acme.kit");
    assert!(kit.installed);
    assert_eq!(kit.source, Some(AuditSource::External));
    assert!(
        kit.external_dependencies
            .iter()
            .any(|dependency| dependency == "the folder it was installed from"),
        "{:?}",
        kit.external_dependencies
    );
    assert_eq!(kit.provenance, "installed from a folder");
    assert!(part(kit, "Advanced Options").applies);
}

#[test]
fn the_audit_changes_nothing_it_reads() {
    let s = setup(FakeHost::new());
    s.install(&Source::Catalogue("massorca.claude".to_owned()), true)
        .expect("installs");
    let before = s.service.list().expect("list");
    audit(&s.service).expect("the audit reads");
    assert_eq!(s.service.list().expect("list"), before);
}
