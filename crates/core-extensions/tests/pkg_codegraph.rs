//! Integration tests for the `codegraph.codegraph` plain-vanilla extension package.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_extensions::contributions::{has_process_permission, is_valid_mcp_argv};
use massorca_core_extensions::host::{CommandRunner, Exit, ProgramResolver};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_extensions::skills::read_skill_summary;
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Extensions, codes};
use massorca_core_store::Store;
use massorca_ext_package::manifest::{self, check_files_present, check_min_host, host_version};
use massorca_ext_package::permission::{PermissionKind, PermissionScope};
use massorca_profile::Profile;
use roxmltree::Document;
use serde_json::json;

const PKG_ID: &str = "codegraph.codegraph";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const FORBIDDEN_SVG_ELEMENTS: [&str; 14] = [
    "script",
    "foreignObject",
    "image",
    "iframe",
    "embed",
    "object",
    "link",
    "audio",
    "video",
    "handler",
    "set",
    "animate",
    "animateMotion",
    "animateTransform",
];

#[derive(Default)]
struct NoopHost;

impl ProgramResolver for NoopHost {
    fn resolve(&self, _binary: &str) -> Option<PathBuf> {
        None
    }
}

impl CommandRunner for NoopHost {
    fn run(&self, _argv: &[String], _log: &Path, _timeout: Duration) -> io::Result<Exit> {
        Ok(Exit {
            code: Some(0),
            timed_out: false,
        })
    }
}

fn package_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/extensions/codegraph.codegraph")
}

fn collect_relative_files(root: &Path, prefix: &str, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(root).expect("read package dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name().into_string().expect("utf-8 file name");
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let file_type = entry.file_type().expect("file type");
        if file_type.is_dir() {
            collect_relative_files(&entry.path(), &rel, out);
        } else {
            assert!(file_type.is_file(), "unexpected entry type at {rel}");
            out.insert(rel);
        }
    }
}

fn setup_profile() -> (tempfile::TempDir, Extensions, Store) {
    let home = tempfile::tempdir().expect("temp home");
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("test".to_owned()),
        |_| None,
    )
    .expect("profile");
    let host = Arc::new(NoopHost);
    let service = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(home.path().join("state.db")).expect("open store");
    (home, service, store)
}

#[test]
fn codegraph_manifest_contributions_assets_and_sanitization_are_valid() {
    let root = package_root();
    let manifest_bytes = fs::read(root.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("min host satisfied");
    let parsed = manifest::parse(&manifest_bytes).expect("parse manifest");
    assert!(
        manifest::validate(&parsed).is_empty(),
        "manifest validation failed: {:?}",
        manifest::validate(&parsed)
    );
    let loaded = manifest::load(&manifest_bytes).expect("load manifest");

    assert_eq!(loaded.id, PKG_ID);
    assert_eq!(loaded.publisher, "codegraph");
    assert_eq!(loaded.api.to_string(), "1.0");
    assert!(loaded.contributes.agent_hooks.is_empty());

    let mut files = BTreeSet::new();
    collect_relative_files(&root, "", &mut files);
    check_files_present(&loaded, files.iter().map(String::as_str)).expect("all files present");

    assert!(has_process_permission(&loaded));
    let process_perm = loaded
        .permissions
        .iter()
        .find(|perm| perm.kind == PermissionKind::Process)
        .expect("process permission");
    assert_eq!(
        process_perm.scope,
        Some(PermissionScope::Process(vec!["codegraph".to_owned()]))
    );

    assert_eq!(loaded.contributes.mcp_servers.len(), 1);
    let mcp = &loaded.contributes.mcp_servers[0];
    assert_eq!(mcp.id, "codegraph-mcp");
    assert_eq!(mcp.command, ["codegraph", "serve", "--mcp"]);
    assert!(is_valid_mcp_argv(&mcp.command));

    let skill_summary = read_skill_summary(&root.join("skills/codegraph-explore/SKILL.md"))
        .expect("readable skill summary");
    assert_eq!(skill_summary.name.as_deref(), Some("codegraph-explore"));
    assert!(
        skill_summary
            .description
            .as_deref()
            .is_some_and(|desc| !desc.trim().is_empty())
    );

    let upstream = fs::read_to_string(root.join("UPSTREAM.md")).expect("read UPSTREAM.md");
    assert!(upstream.contains("https://github.com/colbymchenry/codegraph"));
    assert!(upstream.contains("2571b3d11a82e945527ae2138d3f8ffa0cd89267"));
    assert!(upstream.contains("2026-12-06"));

    let svg_text = fs::read_to_string(root.join("media/icon.svg")).expect("read icon.svg");
    let doc = Document::parse(&svg_text).expect("valid SVG XML");
    let svg_root = doc.root_element();
    assert_eq!(svg_root.tag_name().name(), "svg");
    assert_eq!(svg_root.tag_name().namespace(), Some(SVG_NAMESPACE));
    for node in doc.descendants().filter(|node| node.is_element()) {
        let name = node.tag_name().name();
        assert!(
            !FORBIDDEN_SVG_ELEMENTS.contains(&name),
            "forbidden SVG element <{name}>"
        );
        for attr in node.attributes() {
            assert!(
                !attr.name().starts_with("on"),
                "forbidden event attribute {}",
                attr.name()
            );
            assert!(
                !attr.value().to_ascii_lowercase().contains("url("),
                "unexpected url() reference in {}",
                attr.name()
            );
            if attr.name() == "href" {
                assert!(
                    attr.value().trim().starts_with('#'),
                    "external href forbidden: {}",
                    attr.value()
                );
            }
        }
    }

    for rel in &files {
        let content = fs::read_to_string(root.join(rel)).expect("package text file is UTF-8");
        for forbidden in ["C:\\Users", "/Users/", "/home/"] {
            assert!(
                !content.contains(forbidden),
                "forbidden host path prefix `{forbidden}` found in {rel}"
            );
        }
    }
}

#[test]
fn codegraph_dir_install_settings_and_removal_cleanup() {
    let (_home, service, store) = setup_profile();
    let source = Source::Dir(package_root());

    let review = service.inspect(&source).expect("inspect package");
    assert_eq!(review.id, PKG_ID);
    assert!(!review.runs_installer);
    assert_eq!(review.mcp_servers.len(), 1);
    assert_eq!(review.mcp_servers[0].id, "codegraph-mcp");

    let entry = service
        .install(&source, Some(&review.consent), false, None)
        .expect("install from dir");
    assert_eq!(entry.id, PKG_ID);
    assert!(entry.enabled);

    let enabled = service.enabled_packages().expect("enabled packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, PKG_ID);
    let installed_manifest = enabled[0]
        .manifest
        .as_ref()
        .expect("trusted installed manifest");
    assert_eq!(installed_manifest.contributes.instructions.len(), 1);
    assert_eq!(installed_manifest.contributes.skills.len(), 1);
    assert_eq!(installed_manifest.contributes.mcp_servers.len(), 1);

    let icon_bytes = service
        .asset(PKG_ID, "media/icon.svg")
        .expect("served icon asset");
    assert_eq!(
        icon_bytes,
        fs::read(package_root().join("media/icon.svg")).expect("source icon")
    );

    let initial = get_package_settings(&service, &store, PKG_ID).expect("default settings");
    assert_eq!(initial.id, PKG_ID);
    assert_eq!(initial.settings.len(), 4);
    assert!(initial.settings.iter().all(|s| s.is_default));
    let by_key: Vec<(&str, serde_json::Value)> = initial
        .settings
        .iter()
        .map(|s| (s.key.as_str(), s.value.clone()))
        .collect();
    assert_eq!(
        by_key,
        [
            ("mcp_enabled", json!(true)),
            ("instructions_enabled", json!(true)),
            ("skills_enabled", json!(true)),
            ("auto_index_enabled", json!(false)),
        ]
    );

    let updated = set_package_setting(&service, &store, PKG_ID, "auto_index_enabled", json!(true))
        .expect("enable auto_index_enabled");
    assert_eq!(updated.value, json!(true));
    assert!(!updated.is_default);

    let toggled_mcp = set_package_setting(&service, &store, PKG_ID, "mcp_enabled", json!(false))
        .expect("disable mcp_enabled");
    assert_eq!(toggled_mcp.value, json!(false));
    assert!(!toggled_mcp.is_default);

    let wrong_type = set_package_setting(&service, &store, PKG_ID, "mcp_enabled", json!("yes"))
        .expect_err("reject non-boolean");
    assert_eq!(wrong_type.code(), codes::SETTING_INVALID);

    let unknown = set_package_setting(&service, &store, PKG_ID, "nonexistent", json!(true))
        .expect_err("reject unknown key");
    assert_eq!(unknown.code(), codes::SETTING_UNKNOWN);

    let owner = settings_owner(PKG_ID);
    assert_eq!(owner, "ext:codegraph.codegraph");
    assert_eq!(
        store
            .list_settings(Some(&owner))
            .expect("stored rows")
            .len(),
        2
    );

    let refreshed = get_package_settings(&service, &store, PKG_ID).expect("persisted settings");
    assert_eq!(refreshed.settings[0].value, json!(false));
    assert_eq!(refreshed.settings[3].value, json!(true));

    service.set_enabled(PKG_ID, false).expect("disable package");
    assert!(service.enabled_packages().expect("empty").is_empty());
    service
        .set_enabled(PKG_ID, true)
        .expect("re-enable package");
    assert_eq!(service.enabled_packages().expect("re-enabled").len(), 1);

    let installed_root = enabled[0].root.clone();
    assert!(installed_root.exists());

    service
        .remove(PKG_ID, false, false, None)
        .expect("remove package");
    assert_eq!(
        clear_package_settings(&store, PKG_ID).expect("clear settings"),
        2
    );
    assert!(
        store
            .list_settings(Some(&owner))
            .expect("empty rows")
            .is_empty()
    );
    assert!(service.enabled_packages().expect("removed").is_empty());
    assert!(!installed_root.exists());
}
