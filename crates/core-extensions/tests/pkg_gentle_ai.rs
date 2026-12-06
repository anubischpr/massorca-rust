//! Integration tests for the `gentleman.gentle-ai` extension package.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_extensions::host::{CommandRunner, Exit, ProgramResolver, ProgramSearch};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_extensions::skills::read_skill_summary;
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Extensions, codes};
use massorca_core_store::Store;
use massorca_ext_package::manifest::{self, check_files_present, check_min_host, host_version};
use massorca_profile::Profile;
use serde_json::json;
use tempfile::TempDir;

#[derive(Debug, Default)]
struct NoopHost;

impl ProgramResolver for NoopHost {
    fn resolve(&self, _binary: &str) -> Option<PathBuf> {
        None
    }

    fn search(&self) -> ProgramSearch {
        ProgramSearch::default()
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
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/extensions/gentleman.gentle-ai")
}

fn collect_relative_files(root: &Path) -> BTreeSet<String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("read package directory")
            .map(|entry| entry.expect("directory entry").path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .expect("relative path")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(rel);
            }
        }
    }

    let mut files = BTreeSet::new();
    walk(root, root, &mut files);
    files
}

fn setup_profile_and_store() -> (TempDir, Extensions, Store) {
    let temp = TempDir::new().expect("temp dir");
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
fn manifest_parses_validates_meets_host_and_references_present_files() {
    let root = package_root();
    let bytes = fs::read(root.join("extension.json")).expect("read extension.json");

    check_min_host(&bytes, &host_version()).expect("package satisfies current host version");

    let parsed = manifest::parse(&bytes).expect("manifest parses");
    let problems = manifest::validate(&parsed);
    assert!(
        problems.is_empty(),
        "unexpected validation problems: {problems:?}"
    );

    let loaded = manifest::load(&bytes).expect("manifest loads cleanly");
    assert_eq!(loaded.id, "gentleman.gentle-ai");
    assert_eq!(loaded.publisher, "gentleman");
    assert_eq!(loaded.api.to_string(), "1.0");
    assert!(loaded.permissions.is_empty());
    assert!(loaded.contributes.agent_hooks.is_empty());
    assert_eq!(loaded.contributes.instructions.len(), 1);
    assert_eq!(loaded.contributes.output_styles.len(), 2);
    assert_eq!(loaded.contributes.skills.len(), 2);
    assert_eq!(loaded.contributes.subagents.len(), 3);
    assert_eq!(loaded.contributes.settings.len(), 5);

    let files = collect_relative_files(&root);
    assert!(files.contains("UPSTREAM.md"));
    assert!(files.contains("README.md"));
    check_files_present(&loaded, files.iter().map(String::as_str))
        .expect("all manifest-referenced files exist in package");

    let logo_svg = fs::read_to_string(root.join("media/icon.svg")).expect("read icon.svg");
    let svg_doc = roxmltree::Document::parse(&logo_svg).expect("icon.svg is valid XML");
    assert_eq!(svg_doc.root_element().tag_name().name(), "svg");
}

#[test]
fn installs_from_dir_exposes_enabled_contributions_and_persists_settings() {
    let (_temp, extensions, store) = setup_profile_and_store();
    let source = Source::Dir(package_root());

    let review = extensions.inspect(&source).expect("inspect package");
    assert_eq!(review.id, "gentleman.gentle-ai");
    assert_eq!(review.risk.level, "high");
    assert!(!review.runs_installer);

    let entry = extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install with review consent");
    assert_eq!(entry.id, "gentleman.gentle-ai");
    assert!(entry.enabled);

    let enabled = extensions.enabled_packages().expect("enabled packages");
    assert_eq!(enabled.len(), 1);
    let pkg = &enabled[0];
    assert_eq!(pkg.id, "gentleman.gentle-ai");
    let manifest = pkg.manifest.as_ref().expect("trusted installed manifest");

    for instruction in &manifest.contributes.instructions {
        assert!(pkg.root.join(&instruction.path).is_file());
    }
    for style in &manifest.contributes.output_styles {
        assert!(pkg.root.join(&style.path).is_file());
    }
    for subagent in &manifest.contributes.subagents {
        assert!(pkg.root.join(&subagent.path).is_file());
    }
    for skill in &manifest.contributes.skills {
        let skill_md = pkg.root.join(&skill.path).join("SKILL.md");
        assert!(skill_md.is_file(), "missing {}", skill_md.display());
        let summary = read_skill_summary(&skill_md).expect("skill summary");
        assert_eq!(summary.name.as_deref(), Some(skill.id.as_str()));
        assert!(summary.description.is_some());
    }

    let initial =
        get_package_settings(&extensions, &store, "gentleman.gentle-ai").expect("default settings");
    assert_eq!(initial.settings.len(), 5);
    assert!(initial.settings.iter().all(|item| item.is_default));

    for (key, next) in [
        ("instructions_enabled", json!(false)),
        ("output_styles_enabled", json!(false)),
        ("output_style", json!("neutral")),
        ("skills_enabled", json!(false)),
        ("subagents_enabled", json!(false)),
    ] {
        let updated = set_package_setting(
            &extensions,
            &store,
            "gentleman.gentle-ai",
            key,
            next.clone(),
        )
        .expect("set package setting");
        assert_eq!(updated.value, next);
        assert!(!updated.is_default);
    }

    let invalid_style = set_package_setting(
        &extensions,
        &store,
        "gentleman.gentle-ai",
        "output_style",
        json!("unknown-style"),
    )
    .expect_err("invalid enum choice must fail");
    assert_eq!(invalid_style.code(), codes::SETTING_INVALID);

    let persisted = get_package_settings(&extensions, &store, "gentleman.gentle-ai")
        .expect("persisted settings");
    let by_key: std::collections::BTreeMap<_, _> = persisted
        .settings
        .iter()
        .map(|s| (s.key.as_str(), &s.value))
        .collect();
    assert_eq!(by_key["instructions_enabled"], &json!(false));
    assert_eq!(by_key["output_styles_enabled"], &json!(false));
    assert_eq!(by_key["output_style"], &json!("neutral"));
    assert_eq!(by_key["skills_enabled"], &json!(false));
    assert_eq!(by_key["subagents_enabled"], &json!(false));

    extensions
        .set_enabled("gentleman.gentle-ai", false)
        .expect("disable package");
    assert!(
        extensions
            .enabled_packages()
            .expect("enabled packages")
            .is_empty()
    );
    extensions
        .set_enabled("gentleman.gentle-ai", true)
        .expect("re-enable package");
    assert_eq!(
        extensions
            .enabled_packages()
            .expect("enabled packages")
            .len(),
        1
    );

    assert!(
        !store
            .list_settings(Some(&settings_owner("gentleman.gentle-ai")))
            .expect("owner settings")
            .is_empty()
    );
    extensions
        .remove("gentleman.gentle-ai", false, false, None)
        .expect("remove package");
    assert_eq!(
        clear_package_settings(&store, "gentleman.gentle-ai").expect("clear settings"),
        5
    );
    assert!(
        store
            .list_settings(Some(&settings_owner("gentleman.gentle-ai")))
            .expect("owner settings cleared")
            .is_empty()
    );
}
