//! Standalone integration verification for the `openmetadata.openmetadata` extension package.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_extensions::contributions::{
    SecretAccess, has_process_permission, is_valid_mcp_argv, secret_access,
};
use massorca_core_extensions::host::{CommandRunner, Exit, ProgramResolver};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_extensions::skills::read_skill_summary;
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Extensions, codes};
use massorca_core_store::Store;
use massorca_ext_package::manifest::{self, check_files_present, check_min_host, host_version};
use massorca_profile::Profile;
use roxmltree::Document;
use serde_json::json;

const PKG_ID: &str = "openmetadata.openmetadata";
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

#[derive(Debug, Default)]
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
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("packages/extensions")
        .join(PKG_ID)
}

fn collect_relative_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read package directory") {
            let entry = entry.expect("dir entry");
            let name = entry.file_name().into_string().expect("utf-8 file name");
            let rel = format!("{prefix}{name}");
            let kind = entry.file_type().expect("file type");
            if kind.is_dir() {
                stack.push((entry.path(), format!("{rel}/")));
            } else if kind.is_file() {
                out.push(rel);
            }
        }
    }
    out.sort();
    out
}

fn setup_profile() -> (tempfile::TempDir, Extensions, Store) {
    let temp = tempfile::tempdir().expect("temp home");
    let home = temp.path().join("home");
    massorca_profile::create_home(&home).expect("create home");
    let profile =
        Profile::resolve_with(Some(home), Some("test".to_owned()), |_| None).expect("profile");
    let host = Arc::new(NoopHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(temp.path().join("state.db")).expect("open store");
    (temp, extensions, store)
}

#[test]
fn manifest_parses_validates_and_matches_package_files_and_svg() {
    let root = package_root();
    let manifest_bytes = fs::read(root.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("min host satisfied");
    let parsed = manifest::parse(&manifest_bytes).expect("manifest::parse");
    let problems = manifest::validate(&parsed);
    assert!(problems.is_empty(), "validation problems: {problems:?}");

    let manifest = manifest::load(&manifest_bytes).expect("manifest::load");
    assert_eq!(manifest.id, PKG_ID);
    assert_eq!(manifest.publisher, "openmetadata");
    assert_eq!(manifest.contributes.instructions.len(), 1);
    assert_eq!(manifest.contributes.skills.len(), 1);
    assert_eq!(manifest.contributes.mcp_servers.len(), 1);
    assert_eq!(manifest.contributes.agent_hooks.len(), 4);
    assert!(has_process_permission(&manifest));
    assert_eq!(secret_access(&manifest), SecretAccess::Any);
    assert!(is_valid_mcp_argv(
        &manifest.contributes.mcp_servers[0].command
    ));

    let files = collect_relative_files(&root);
    let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
    check_files_present(&manifest, file_refs).expect("all referenced files exist");

    // Verify additional required package files exist on disk.
    assert!(root.join("UPSTREAM.md").is_file());
    assert!(root.join("README.md").is_file());
    assert!(root.join("hooks/policy-hook.sh").is_file());

    // Verify skill frontmatter parses cleanly.
    let skill_summary = read_skill_summary(&root.join("skills/data-governance/SKILL.md"))
        .expect("SKILL.md readable");
    assert_eq!(skill_summary.name.as_deref(), Some("data-governance"));
    assert!(skill_summary.description.is_some());

    // Verify listing SVG parses as static, self-contained SVG XML.
    let svg_text = fs::read_to_string(root.join("media/icon.svg")).expect("read icon.svg");
    let doc = Document::parse(&svg_text).expect("valid SVG XML");
    let svg_root = doc.root_element();
    assert_eq!(svg_root.tag_name().name(), "svg");
    assert_eq!(svg_root.tag_name().namespace(), Some(SVG_NAMESPACE));
    for node in doc.descendants().filter(|n| n.is_element()) {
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
                "unexpected external url() in {}",
                attr.name()
            );
            if attr.name() == "href" {
                assert!(
                    attr.value().starts_with('#'),
                    "external href {}",
                    attr.value()
                );
            }
        }
    }
}

#[test]
fn dir_install_settings_secret_ref_validation_and_removal_cleanup() {
    let (_temp, service, store) = setup_profile();
    let source = Source::Dir(package_root());

    let review = service.inspect(&source).expect("inspect openmetadata dir");
    assert_eq!(review.id, PKG_ID);
    assert!(!review.runs_installer);

    service
        .install(&source, Some(&review.consent), false, None)
        .expect("install from Source::Dir");

    let enabled = service.enabled_packages().expect("enabled_packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, PKG_ID);
    assert!(enabled[0].manifest.is_ok());

    let initial = get_package_settings(&service, &store, PKG_ID).expect("get_package_settings");
    let by_key: BTreeMap<String, _> = initial
        .settings
        .iter()
        .map(|s| (s.key.clone(), s))
        .collect();

    assert_eq!(by_key["server_url"].value_type, "string");
    assert_eq!(by_key["server_url"].default, json!(""));
    assert_eq!(
        by_key["server_url"].placeholder.as_deref(),
        Some("https://openmetadata.example.com/api")
    );
    assert_eq!(by_key["read_profile"].default, json!("reader"));
    assert_eq!(by_key["write_profile"].default, json!(""));
    assert_eq!(by_key["read_token_ref"].value_type, "secret_ref");
    assert_eq!(by_key["read_token_ref"].default, json!(""));
    assert_eq!(
        by_key["read_token_ref"].placeholder.as_deref(),
        Some("OPENMETADATA_READ_TOKEN")
    );
    assert_eq!(by_key["write_token_ref"].value_type, "secret_ref");
    assert_eq!(by_key["write_token_ref"].default, json!(""));
    assert_eq!(
        by_key["write_token_ref"].placeholder.as_deref(),
        Some("OPENMETADATA_WRITE_TOKEN")
    );
    assert_eq!(by_key["instructions_enabled"].default, json!(true));
    assert_eq!(by_key["skills_enabled"].default, json!(true));
    assert_eq!(by_key["mcp_enabled"].default, json!(false));

    for hook_key in [
        "hook_session_start_enabled",
        "hook_pre_tool_use_enabled",
        "hook_post_tool_use_enabled",
        "hook_stop_enabled",
    ] {
        assert_eq!(by_key[hook_key].value_type, "boolean", "{hook_key}");
        assert_eq!(by_key[hook_key].default, json!(false), "{hook_key}");
    }

    // Reject plaintext JWT/secret values on both secret_ref settings without echoing them.
    let fake_jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.signature";
    for secret_key in ["read_token_ref", "write_token_ref"] {
        let err = set_package_setting(&service, &store, PKG_ID, secret_key, json!(fake_jwt))
            .expect_err("plaintext JWT must be rejected");
        assert_eq!(err.code(), codes::SETTING_INVALID);
        assert!(
            !err.to_string().contains(fake_jwt),
            "error must never echo plaintext secret"
        );
    }

    // Accept Vault secret names and toggle hook/feature booleans.
    let read_ref = set_package_setting(
        &service,
        &store,
        PKG_ID,
        "read_token_ref",
        json!("OPENMETADATA_READ_TOKEN"),
    )
    .expect("accept Vault secret name for read_token_ref");
    assert_eq!(read_ref.value, json!("OPENMETADATA_READ_TOKEN"));

    let write_ref = set_package_setting(
        &service,
        &store,
        PKG_ID,
        "write_token_ref",
        json!("OPENMETADATA_WRITE_TOKEN"),
    )
    .expect("accept Vault secret name for write_token_ref");
    assert_eq!(write_ref.value, json!("OPENMETADATA_WRITE_TOKEN"));

    for hook_key in [
        "hook_session_start_enabled",
        "hook_pre_tool_use_enabled",
        "hook_post_tool_use_enabled",
        "hook_stop_enabled",
    ] {
        let updated = set_package_setting(&service, &store, PKG_ID, hook_key, json!(true))
            .expect("toggle hook boolean");
        assert_eq!(updated.value, json!(true));
        assert!(!updated.is_default);
    }

    let toggled_mcp = set_package_setting(&service, &store, PKG_ID, "mcp_enabled", json!(true))
        .expect("toggle mcp_enabled");
    assert_eq!(toggled_mcp.value, json!(true));

    let url = set_package_setting(
        &service,
        &store,
        PKG_ID,
        "server_url",
        json!("https://openmetadata.example.com/api"),
    )
    .expect("set server_url");
    assert_eq!(url.value, json!("https://openmetadata.example.com/api"));

    let persisted = get_package_settings(&service, &store, PKG_ID).expect("re-read settings");
    let persisted_map: BTreeMap<String, _> = persisted
        .settings
        .iter()
        .map(|s| (s.key.clone(), s.value.clone()))
        .collect();
    assert_eq!(
        persisted_map["read_token_ref"],
        json!("OPENMETADATA_READ_TOKEN")
    );
    assert_eq!(
        persisted_map["write_token_ref"],
        json!("OPENMETADATA_WRITE_TOKEN")
    );
    assert_eq!(persisted_map["hook_pre_tool_use_enabled"], json!(true));
    assert_eq!(persisted_map["mcp_enabled"], json!(true));

    // Preserve unrelated global setting across removal cleanup.
    store
        .set_setting("global", "unrelated_setting", "keep")
        .expect("unrelated setting");

    let removed = service
        .remove(PKG_ID, false, false, None)
        .expect("remove openmetadata package");
    assert_eq!(removed.id, PKG_ID);
    assert!(removed.failures.is_empty());

    let cleared = clear_package_settings(&store, PKG_ID).expect("clear_package_settings");
    assert_eq!(cleared, 8);
    assert!(
        store
            .list_settings(Some(&settings_owner(PKG_ID)))
            .expect("list owner settings")
            .is_empty()
    );
    assert!(
        service
            .enabled_packages()
            .expect("enabled_packages after remove")
            .is_empty()
    );
    assert!(!service.layout().package_root(PKG_ID).exists());
    assert_eq!(
        store
            .get_setting("global", "unrelated_setting")
            .expect("get unrelated"),
        Some("keep".to_owned())
    );
}
