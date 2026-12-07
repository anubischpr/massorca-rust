//! Integration tests for the `upstash.context7` plain-vanilla extension package.

use std::collections::BTreeSet;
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
use massorca_ext_package::manifest::{
    self, check_files_present, check_min_host, host_version, listing::Category,
};
use massorca_profile::Profile;
use roxmltree::Document;
use serde_json::json;
use tempfile::TempDir;

const PACKAGE_ID: &str = "upstash.context7";
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";

#[derive(Debug, Default)]
struct TestHost;

impl ProgramResolver for TestHost {
    fn resolve(&self, _binary: &str) -> Option<PathBuf> {
        None
    }
}

impl CommandRunner for TestHost {
    fn run(&self, _argv: &[String], _log: &Path, _timeout: Duration) -> io::Result<Exit> {
        Ok(Exit {
            code: Some(0),
            timed_out: false,
        })
    }
}

fn package_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/extensions/upstash.context7")
        .canonicalize()
        .expect("upstash.context7 package directory exists")
}

fn collect_relative_files(root: &Path) -> BTreeSet<String> {
    fn walk(base: &Path, current: &Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(current).expect("read package dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .expect("relative to package root")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel);
            }
        }
    }

    let mut files = BTreeSet::new();
    walk(root, root, &mut files);
    files
}

fn setup_service() -> (TempDir, Extensions, Store) {
    let temp = tempfile::tempdir().expect("temp dir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("create temp home");
    let profile = Profile::resolve_with(Some(home), Some("test".to_owned()), |_| None)
        .expect("resolve test profile");
    let host = Arc::new(TestHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(temp.path().join("state.db")).expect("open store");
    (temp, extensions, store)
}

#[test]
fn context7_manifest_permissions_files_and_svg_are_valid() {
    let dir = package_dir();
    let manifest_bytes = fs::read(dir.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("meets host version requirement");

    let parsed = manifest::parse(&manifest_bytes).expect("manifest::parse succeeds");
    let problems = manifest::validate(&parsed);
    assert!(problems.is_empty(), "validation problems: {problems:?}");

    let manifest = manifest::load(&manifest_bytes).expect("manifest::load succeeds");
    assert_eq!(manifest.id, PACKAGE_ID);
    assert_eq!(manifest.publisher, "upstash");
    assert_eq!(manifest.api.to_string(), "1.0");
    assert_eq!(manifest.surfaces.len(), 1);
    assert_eq!(manifest.modes, vec!["workspaces"]);
    assert_eq!(
        manifest.listing.as_ref().and_then(|l| l.category),
        Some(Category::Extensions)
    );
    assert!(
        manifest.contributes.agent_hooks.is_empty(),
        "plain-vanilla package ships zero hook-runner hooks"
    );

    let files = collect_relative_files(&dir);
    assert!(files.contains("UPSTREAM.md"));
    assert!(files.contains("README.md"));
    check_files_present(&manifest, files.iter().map(String::as_str))
        .expect("all referenced files exist");

    assert!(has_process_permission(&manifest));
    assert_eq!(
        secret_access(&manifest),
        SecretAccess::Named(vec!["CONTEXT7_API_KEY".to_owned()])
    );
    assert!(secret_access(&manifest).allows("CONTEXT7_API_KEY"));
    assert!(!secret_access(&manifest).allows("OTHER_API_KEY"));

    assert_eq!(manifest.contributes.mcp_servers.len(), 1);
    let mcp = &manifest.contributes.mcp_servers[0];
    assert_eq!(mcp.id, "context7");
    assert_eq!(mcp.command, vec!["npx", "-y", "@upstash/context7-mcp"]);
    assert!(is_valid_mcp_argv(&mcp.command));

    let svg_text = fs::read_to_string(dir.join("media/icon.svg")).expect("read icon.svg");
    let svg_doc = Document::parse(&svg_text).expect("icon.svg parses as XML");
    let root = svg_doc.root_element();
    assert_eq!(root.tag_name().name(), "svg");
    assert_eq!(root.tag_name().namespace(), Some(SVG_NAMESPACE));
    let forbidden = ["script", "foreignObject", "iframe", "embed", "object"];
    for node in svg_doc.descendants().filter(|n| n.is_element()) {
        assert!(
            !forbidden.contains(&node.tag_name().name()),
            "forbidden SVG element: {}",
            node.tag_name().name()
        );
        for attr in node.attributes() {
            assert!(
                !attr.name().starts_with("on"),
                "forbidden event attribute: {}",
                attr.name()
            );
            assert!(
                attr.name() != "href" || attr.value().starts_with('#'),
                "forbidden external href: {}",
                attr.value()
            );
        }
    }

    let skill_summary = read_skill_summary(&dir.join("skills/context7-docs/SKILL.md"))
        .expect("SKILL.md parses summary");
    assert_eq!(skill_summary.name.as_deref(), Some("context7-docs"));
    assert!(
        skill_summary
            .description
            .as_deref()
            .is_some_and(|desc| !desc.is_empty()),
        "SKILL.md has non-empty description"
    );
}

#[test]
fn context7_install_settings_validation_and_removal_lifecycle() {
    let (_temp, extensions, store) = setup_service();
    let source = Source::Dir(package_dir());

    let review = extensions.inspect(&source).expect("inspect package");
    assert!(!review.runs_installer);
    extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install from Source::Dir");

    let enabled = extensions.enabled_packages().expect("list enabled");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, PACKAGE_ID);
    let trusted = enabled[0].manifest.as_ref().expect("trusted manifest");
    assert_eq!(trusted.contributes.instructions.len(), 1);
    assert_eq!(trusted.contributes.skills.len(), 1);
    assert_eq!(trusted.contributes.mcp_servers.len(), 1);

    let initial = get_package_settings(&extensions, &store, PACKAGE_ID).expect("default settings");
    assert_eq!(initial.id, PACKAGE_ID);
    assert_eq!(initial.settings.len(), 5);
    assert!(initial.settings.iter().all(|s| s.is_default));

    let by_key = |key: &str| {
        initial
            .settings
            .iter()
            .find(|item| item.key == key)
            .expect("setting exists")
    };
    assert_eq!(by_key("api_key_ref").value_type, "secret_ref");
    assert_eq!(by_key("api_key_ref").default, json!(""));
    assert_eq!(
        by_key("api_key_ref").placeholder.as_deref(),
        Some("CONTEXT7_API_KEY")
    );
    assert_eq!(
        by_key("api_key_ref").help.as_deref(),
        Some("Optional Vault secret name holding a Context7 API key (never paste a raw key).")
    );
    assert_eq!(by_key("server_url").value_type, "string");
    assert_eq!(by_key("server_url").default, json!(""));
    assert_eq!(
        by_key("server_url").placeholder.as_deref(),
        Some("https://mcp.context7.com/mcp")
    );
    assert_eq!(by_key("mcp_enabled").value, json!(true));
    assert_eq!(by_key("instructions_enabled").value, json!(true));
    assert_eq!(by_key("skills_enabled").value, json!(true));

    // Reject plaintext token on `secret_ref` without echoing it.
    let raw_token = "ctx7sk-plaintext-token-never-store";
    let err = set_package_setting(
        &extensions,
        &store,
        PACKAGE_ID,
        "api_key_ref",
        json!(raw_token),
    )
    .expect_err("rejects plaintext secret");
    assert_eq!(err.code(), codes::SETTING_INVALID);
    assert!(
        !err.to_string().contains(raw_token),
        "error must not echo rejected secret input"
    );

    // Accept Vault secret reference name and server URL override.
    let saved_ref = set_package_setting(
        &extensions,
        &store,
        PACKAGE_ID,
        "api_key_ref",
        json!("CONTEXT7_API_KEY"),
    )
    .expect("accepts Vault secret name");
    assert_eq!(saved_ref.value, json!("CONTEXT7_API_KEY"));
    assert!(!saved_ref.is_default);

    let saved_url = set_package_setting(
        &extensions,
        &store,
        PACKAGE_ID,
        "server_url",
        json!("https://mcp.context7.com/mcp"),
    )
    .expect("accepts server_url");
    assert_eq!(saved_url.value, json!("https://mcp.context7.com/mcp"));

    let disabled_mcp =
        set_package_setting(&extensions, &store, PACKAGE_ID, "mcp_enabled", json!(false))
            .expect("toggles mcp_enabled");
    assert_eq!(disabled_mcp.value, json!(false));

    let updated = get_package_settings(&extensions, &store, PACKAGE_ID).expect("reloads settings");
    assert_eq!(
        updated
            .settings
            .iter()
            .find(|s| s.key == "api_key_ref")
            .unwrap()
            .value,
        json!("CONTEXT7_API_KEY")
    );
    assert_eq!(
        updated
            .settings
            .iter()
            .find(|s| s.key == "server_url")
            .unwrap()
            .value,
        json!("https://mcp.context7.com/mcp")
    );
    assert_eq!(
        updated
            .settings
            .iter()
            .find(|s| s.key == "mcp_enabled")
            .unwrap()
            .value,
        json!(false)
    );

    // Removal cleanup: drop package and clear per-package settings under `ext:<id>`.
    store
        .set_setting("global", "unrelated_setting", "keep")
        .expect("write unrelated setting");

    extensions
        .remove(PACKAGE_ID, false, false, None)
        .expect("remove package");
    assert!(
        extensions
            .enabled_packages()
            .expect("list enabled after removal")
            .is_empty()
    );
    assert!(!extensions.layout().package_root(PACKAGE_ID).exists());

    let cleared = clear_package_settings(&store, PACKAGE_ID).expect("clear package settings");
    assert_eq!(cleared, 3);
    assert!(
        store
            .list_settings(Some(&settings_owner(PACKAGE_ID)))
            .expect("list ext owner rows")
            .is_empty()
    );
    assert_eq!(
        store
            .get_setting("global", "unrelated_setting")
            .expect("read unrelated setting"),
        Some("keep".to_owned())
    );
}
