//! The `test-hooks` feature (test-only crash points, `MASSORCA_TEST_CRASH_AT`) never reaches a release build: only
//! dev-dependency sections may enable it, and only core-agents declares it. A normal or build dependency, or another
//! crate's feature that forwards it, would put the crash points in every binary that depends on it.

use std::fs;
use std::path::{Path, PathBuf};

const FEATURE: &str = "test-hooks";

/// The workspace's manifests: the root one and every crate's.
fn manifests() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut out = vec![root.join("Cargo.toml")];
    let crates = fs::read_dir(root.join("crates")).expect("the crates folder");
    for entry in crates.flatten() {
        let manifest = entry.path().join("Cargo.toml");
        if manifest.is_file() {
            out.push(manifest);
        }
    }
    out
}

/// Where `test-hooks` may appear: a dev-dependency section, or the feature's own declaration in core-agents.
fn allowed(manifest: &Path, section: &str, line: &str) -> bool {
    let dev = section == "dev-dependencies" || section.ends_with(".dev-dependencies");
    let declaration = section == "features"
        && manifest.ends_with(Path::new("core-agents").join("Cargo.toml"))
        && line.trim_start().starts_with(&format!("{FEATURE} ="));
    dev || declaration
}

#[test]
fn only_dev_dependencies_enable_the_test_hooks_feature() {
    let mut offending = Vec::new();
    let mut checked = 0;
    for manifest in manifests() {
        let text = fs::read_to_string(&manifest).expect("a manifest");
        checked += 1;
        let mut section = String::new();
        for (number, line) in text.lines().enumerate() {
            let code = line.split('#').next().unwrap_or_default().trim();
            if let Some(header) = code
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
            {
                section = header.trim_matches(['[', ']']).to_owned();
                continue;
            }
            if code.contains(FEATURE) && !allowed(&manifest, &section, code) {
                offending.push(format!(
                    "{}:{} [{section}] {code}",
                    manifest.display(),
                    number + 1
                ));
            }
        }
    }
    assert!(checked > 10, "only {checked} manifests were found");
    assert!(
        offending.is_empty(),
        "`{FEATURE}` is enabled outside dev-dependencies, so a release build would carry the crash points:\n{}",
        offending.join("\n")
    );
}

/// Whether a manifest dev-depends on `massorca-server` without enabling `test-hooks` on `massorca-core-agents` in a
/// dev-dependency section. Such a test build would run the server's usage refresher without the reach gate, which
/// keeps every test build off the real vendor hosts.
fn server_tests_lack_the_reach_gate(text: &str) -> bool {
    let mut section = String::new();
    let mut server = false;
    let mut hooks = false;
    for line in text.lines() {
        let code = line.split('#').next().unwrap_or_default().trim();
        if let Some(header) = code
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            section = header.trim_matches(['[', ']']).to_owned();
            continue;
        }
        if section != "dev-dependencies" && !section.ends_with(".dev-dependencies") {
            continue;
        }
        let key = code.split(['=', '.']).next().unwrap_or_default().trim();
        server |= key == "massorca-server";
        hooks |= key == "massorca-core-agents" && code.contains(FEATURE);
    }
    server && !hooks
}

#[test]
fn every_crate_that_tests_against_the_server_enables_the_test_hooks() {
    let offending: Vec<String> = manifests()
        .into_iter()
        .filter(|manifest| {
            server_tests_lack_the_reach_gate(&fs::read_to_string(manifest).expect("a manifest"))
        })
        .map(|manifest| manifest.display().to_string())
        .collect();
    assert!(
        offending.is_empty(),
        "these dev-depend on massorca-server without massorca-core-agents `{FEATURE}`, so their tests could reach a \
         real vendor host:\n{}",
        offending.join("\n")
    );
}

#[test]
fn the_reach_gate_check_flags_a_server_dev_dependency_without_the_hooks() {
    let hooks = r#"massorca-core-agents = { workspace = true, features = ["test-hooks"] }"#;
    assert!(server_tests_lack_the_reach_gate(
        "[dev-dependencies]\nmassorca-server.workspace = true\n"
    ));
    assert!(!server_tests_lack_the_reach_gate(&format!(
        "[dev-dependencies]\nmassorca-server.workspace = true\n{hooks}\n"
    )));
    // A normal dependency on the hooks does not count, and a crate that does not test against the server is not asked.
    assert!(server_tests_lack_the_reach_gate(&format!(
        "[dependencies]\n{hooks}\n[dev-dependencies]\nmassorca-server = {{ workspace = true }}\n"
    )));
    assert!(!server_tests_lack_the_reach_gate(
        "[dependencies]\nmassorca-server.workspace = true\n"
    ));
}

#[test]
fn the_check_flags_a_normal_dependency_and_allows_dev_dependencies() {
    let cli = Path::new("crates/cli/Cargo.toml");
    let line = r#"massorca-core-agents = { workspace = true, features = ["test-hooks"] }"#;
    assert!(allowed(cli, "dev-dependencies", line));
    assert!(allowed(cli, "target.'cfg(unix)'.dev-dependencies", line));
    assert!(!allowed(cli, "dependencies", line));
    assert!(!allowed(cli, "build-dependencies", line));
    assert!(!allowed(
        cli,
        "features",
        r#"hooks = ["massorca-core-agents/test-hooks"]"#
    ));
    let agents = Path::new("crates/core-agents/Cargo.toml");
    assert!(allowed(agents, "features", "test-hooks = []"));
    assert!(!allowed(agents, "features", r#"default = ["test-hooks"]"#));
}
