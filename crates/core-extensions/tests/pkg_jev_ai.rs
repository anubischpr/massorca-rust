//! Integration tests for the plain-vanilla `jev.jev-ai` extension package.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_extensions::host::{CommandRunner, Exit, ProgramResolver};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Extensions, codes};
use massorca_core_store::Store;
use massorca_ext_package::manifest::{self, check_files_present, check_min_host, host_version};
use massorca_profile::Profile;
use serde_json::json;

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
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/extensions/jev.jev-ai")
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(current).expect("read package directory") {
        let entry = entry.expect("directory entry");
        let path = entry.path();
        if path.is_dir() {
            collect_relative_files(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("relative to package root")
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel);
        }
    }
}

fn setup_service() -> (tempfile::TempDir, Extensions, Store) {
    let home = tempfile::tempdir().expect("temp home");
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("test".to_owned()),
        |_| None,
    )
    .expect("profile resolves");
    let host = Arc::new(NoopHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(home.path().join("state.db")).expect("store opens");
    (home, extensions, store)
}

#[test]
fn manifest_parses_validates_loads_and_matches_package_files() {
    let root = package_root();
    let manifest_bytes = fs::read(root.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("min host satisfied");
    let parsed = manifest::parse(&manifest_bytes).expect("manifest parses");
    assert_eq!(parsed.id, "jev.jev-ai");
    assert_eq!(parsed.publisher, "jev");
    assert_eq!(parsed.api.to_string(), "1.0");
    assert!(parsed.contributes.agent_hooks.is_empty());

    let problems = manifest::validate(&parsed);
    assert!(
        problems.is_empty(),
        "unexpected manifest validation problems: {problems:?}"
    );

    let loaded = manifest::load(&manifest_bytes).expect("manifest loads");
    assert_eq!(loaded, parsed);

    let mut files = BTreeSet::new();
    collect_relative_files(&root, &root, &mut files);
    assert!(files.contains("UPSTREAM.md"));
    assert!(files.contains("README.md"));
    assert!(files.contains("media/icon.svg"));
    assert!(files.contains("instructions/fast-judgment.md"));
    assert!(files.contains("skills/fast-judgment/SKILL.md"));
    assert!(files.contains("subagents/judgment-verifier.md"));

    check_files_present(&loaded, files.iter().map(String::as_str))
        .expect("all manifest-referenced files exist");

    let svg = fs::read_to_string(root.join("media/icon.svg")).expect("read icon.svg");
    roxmltree::Document::parse(&svg).expect("icon.svg is valid XML");
}

#[test]
fn dir_install_enables_package_validates_settings_and_cleans_up_on_removal() {
    let (_home, extensions, store) = setup_service();
    let source = Source::Dir(package_root());

    let review = extensions.inspect(&source).expect("inspect jev.jev-ai");
    assert_eq!(review.id, "jev.jev-ai");
    assert!(!review.runs_installer);

    let entry = extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install jev.jev-ai");
    assert_eq!(entry.id, "jev.jev-ai");
    assert!(entry.enabled);

    let enabled = extensions.enabled_packages().expect("enabled packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, "jev.jev-ai");
    assert_eq!(enabled[0].version, "1.0.0");
    let manifest = enabled[0].manifest.as_ref().expect("trusted manifest");
    assert_eq!(manifest.contributes.instructions.len(), 1);
    assert_eq!(manifest.contributes.skills.len(), 1);
    assert_eq!(manifest.contributes.subagents.len(), 1);
    assert!(manifest.contributes.agent_hooks.is_empty());

    let initial =
        get_package_settings(&extensions, &store, "jev.jev-ai").expect("initial settings");
    assert_eq!(initial.id, "jev.jev-ai");
    assert_eq!(initial.settings.len(), 7);
    assert!(initial.settings.iter().all(|item| item.is_default));

    let by_key = |key: &str| {
        initial
            .settings
            .iter()
            .find(|item| item.key == key)
            .unwrap_or_else(|| panic!("missing setting {key}"))
    };
    assert_eq!(by_key("routing_enabled").value, json!(true));
    assert_eq!(by_key("confidence_threshold").value, json!(0.75));
    assert!(by_key("confidence_threshold").help.is_some());
    assert_eq!(by_key("routing_strategy").value, json!("balanced"));
    assert_eq!(
        by_key("routing_strategy").choices.as_deref(),
        Some(
            &[
                "balanced".to_owned(),
                "fast".to_owned(),
                "strict".to_owned()
            ][..]
        )
    );
    assert_eq!(by_key("instructions_enabled").value, json!(true));
    assert_eq!(by_key("skills_enabled").value, json!(true));
    assert_eq!(by_key("subagents_enabled").value, json!(true));
    assert_eq!(by_key("api_key_ref").value_type, "secret_ref");
    assert_eq!(by_key("api_key_ref").value, json!(""));
    assert_eq!(
        by_key("api_key_ref").placeholder.as_deref(),
        Some("JEV_API_KEY")
    );
    assert_eq!(
        by_key("api_key_ref").help.as_deref(),
        Some("Vault secret name holding the Jev judgment API key (never paste a raw token).")
    );

    let plaintext = "sk-jev-raw-token-must-be-rejected";
    let rejected = set_package_setting(
        &extensions,
        &store,
        "jev.jev-ai",
        "api_key_ref",
        json!(plaintext),
    )
    .expect_err("plaintext secret rejected");
    assert_eq!(rejected.code(), codes::SETTING_INVALID);
    assert!(!rejected.to_string().contains(plaintext));

    let bad_strategy = set_package_setting(
        &extensions,
        &store,
        "jev.jev-ai",
        "routing_strategy",
        json!("reckless"),
    )
    .expect_err("invalid enum choice rejected");
    assert_eq!(bad_strategy.code(), codes::SETTING_INVALID);

    let updated_secret = set_package_setting(
        &extensions,
        &store,
        "jev.jev-ai",
        "api_key_ref",
        json!("JEV_API_KEY"),
    )
    .expect("valid Vault secret ref accepted");
    assert_eq!(updated_secret.value, json!("JEV_API_KEY"));
    assert!(!updated_secret.is_default);

    let updated_threshold = set_package_setting(
        &extensions,
        &store,
        "jev.jev-ai",
        "confidence_threshold",
        json!(0.9),
    )
    .expect("confidence_threshold updates");
    assert_eq!(updated_threshold.value, json!(0.9));
    assert!(!updated_threshold.is_default);

    let updated_strategy = set_package_setting(
        &extensions,
        &store,
        "jev.jev-ai",
        "routing_strategy",
        json!("strict"),
    )
    .expect("routing_strategy updates");
    assert_eq!(updated_strategy.value, json!("strict"));
    assert!(!updated_strategy.is_default);

    let fetched = get_package_settings(&extensions, &store, "jev.jev-ai").expect("reload settings");
    let reloaded = |key: &str| {
        fetched
            .settings
            .iter()
            .find(|item| item.key == key)
            .expect("setting exists")
            .value
            .clone()
    };
    assert_eq!(reloaded("api_key_ref"), json!("JEV_API_KEY"));
    assert_eq!(reloaded("confidence_threshold"), json!(0.9));
    assert_eq!(reloaded("routing_strategy"), json!("strict"));

    store
        .set_setting("global", "keep_other_owner", "true")
        .expect("other owner setting");
    assert_eq!(
        clear_package_settings(&store, "jev.jev-ai").expect("clear package settings"),
        3
    );
    assert!(
        store
            .list_settings(Some(&settings_owner("jev.jev-ai")))
            .expect("list owner settings")
            .is_empty()
    );
    assert_eq!(
        store
            .get_setting("global", "keep_other_owner")
            .expect("other owner kept"),
        Some("true".to_owned())
    );

    let removed = extensions
        .remove("jev.jev-ai", false, false, None)
        .expect("remove jev.jev-ai");
    assert_eq!(removed.id, "jev.jev-ai");
    assert!(removed.failures.is_empty());
    assert!(
        extensions
            .enabled_packages()
            .expect("enabled packages after remove")
            .is_empty()
    );
    assert!(!extensions.layout().resolve(&entry.path).exists());
}
