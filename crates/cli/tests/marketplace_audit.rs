//! `massorca marketplace audit` (SKL-43) against a sandboxed service whose `PATH` is an empty folder, so the audit probes
//! no vendor CLI and no test runs one.

mod harness;

use harness::{Sandbox, stdout_text};
use tempfile::TempDir;

/// A sandbox whose service sees an empty folder as its whole `PATH`, and never the registry's.
fn sandbox() -> (Sandbox, TempDir) {
    let bin = TempDir::new().expect("an empty PATH folder");
    let sandbox = Sandbox::new();
    sandbox.set_env("PATH", bin.path().to_str().expect("utf-8 path"));
    sandbox.set_env("MASSORCA_VENDOR_PATH", "process");
    (sandbox, bin)
}

#[test]
fn the_audit_lists_each_built_in_row_with_its_parts_and_its_source() {
    let (sandbox, _bin) = sandbox();
    let result = sandbox.json_ok("default", &["marketplace", "audit"]);
    let rows = result["rows"].as_array().expect("the rows");
    assert_eq!(rows.len(), 7, "the seven built-in entries: {result}");
    assert!(rows.iter().all(|row| row["page"]["state"] == "opens"));

    let claude = rows
        .iter()
        .find(|row| row["id"] == "massorca.claude")
        .expect("the claude row");
    assert_eq!(claude["kind"], "agents");
    assert_eq!(claude["installed"], false);
    assert_eq!(claude["source"], "external");
    assert_eq!(claude["external_dependencies"][0], "claude on the host");
    let parts: Vec<&str> = claude["sections"]
        .as_array()
        .expect("the parts")
        .iter()
        .filter_map(|section| section["part"].as_str())
        .collect();
    assert_eq!(parts.len(), 9, "the nine parts: {parts:?}");
    assert_eq!(parts.last(), Some(&"Danger Zone"));
}

#[test]
fn the_human_lines_name_each_row_its_source_and_what_its_page_leaves_out() {
    let (sandbox, _bin) = sandbox();
    let outcome = sandbox.run("default", &["marketplace", "audit"]).success();
    let text = stdout_text(&outcome);
    assert!(
        text.contains("massorca.claude  agents  page opens  external (claude on the host)"),
        "{text}"
    );
    assert!(
        text.contains("left out: Advanced Options (Advanced options appear once"),
        "{text}"
    );
    assert!(text.contains("from: built-in catalogue"), "{text}");
}

#[test]
fn strict_passes_when_every_page_opens() {
    let (sandbox, _bin) = sandbox();
    sandbox
        .run("default", &["marketplace", "audit", "--strict"])
        .success();
}
