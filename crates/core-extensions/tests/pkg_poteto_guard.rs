//! End-to-end manifest, asset, install, settings, and removal tests for `packages/extensions/poteto.poteto-guard`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use massorca_core_extensions::codes;
use massorca_core_extensions::host::{CommandRunner, Exit, ProgramResolver};
use massorca_core_extensions::package_settings::{
    clear_package_settings, get_package_settings, set_package_setting, settings_owner,
};
use massorca_core_extensions::skills::read_skill_summary;
use massorca_core_extensions::source::Source;
use massorca_core_extensions::{Extensions, Lockfile};
use massorca_core_store::Store;
use massorca_ext_package::manifest;
use massorca_ext_package::manifest::agent::AgentHookEvent;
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

fn package_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/extensions/poteto.poteto-guard")
        .canonicalize()
        .expect("poteto.poteto-guard package directory exists")
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut Vec<String>) {
    let entries = fs::read_dir(current).expect("read package directory");
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_relative_files(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .expect("relative to package root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

#[test]
fn poteto_guard_manifest_assets_and_skill_frontmatter_are_valid() {
    let dir = package_dir();
    let manifest_bytes = fs::read(dir.join("extension.json")).expect("read extension.json");

    manifest::check_min_host(&manifest_bytes, &manifest::host_version())
        .expect("host satisfies requires.massorca");
    let parsed = manifest::parse(&manifest_bytes).expect("manifest::parse succeeds");
    let problems = manifest::validate(&parsed);
    assert!(
        problems.is_empty(),
        "manifest::validate problems: {problems:?}"
    );
    let loaded = manifest::load(&manifest_bytes).expect("manifest::load succeeds");

    assert_eq!(loaded.id, "poteto.poteto-guard");
    assert_eq!(loaded.publisher, "poteto");
    assert_eq!(loaded.api.to_string(), "1.0");
    assert_eq!(loaded.contributes.instructions.len(), 1);
    assert_eq!(loaded.contributes.skills.len(), 1);
    assert_eq!(loaded.contributes.subagents.len(), 1);
    assert_eq!(loaded.contributes.agent_hooks.len(), 1);
    assert_eq!(
        loaded.contributes.agent_hooks[0].event,
        AgentHookEvent::PreToolUse
    );
    assert_eq!(
        loaded.contributes.agent_hooks[0].setting_toggle.as_deref(),
        Some("hooks_enabled")
    );

    let mut files = Vec::new();
    collect_relative_files(&dir, &dir, &mut files);
    let file_refs: Vec<&str> = files.iter().map(String::as_str).collect();
    manifest::check_files_present(&loaded, file_refs).expect("all referenced files exist");

    assert!(dir.join("UPSTREAM.md").is_file(), "UPSTREAM.md exists");
    assert!(dir.join("README.md").is_file(), "README.md exists");
    assert!(
        dir.join("hooks/guard.sh").is_file(),
        "hooks/guard.sh exists"
    );

    let svg_text = fs::read_to_string(dir.join("media/icon.svg")).expect("read SVG icon");
    let svg_doc = roxmltree::Document::parse(&svg_text).expect("SVG parses as XML");
    let root = svg_doc.root_element();
    assert_eq!(root.tag_name().name(), "svg");
    assert_eq!(
        root.tag_name().namespace(),
        Some("http://www.w3.org/2000/svg")
    );
    assert!(
        !svg_doc
            .descendants()
            .any(|node| matches!(node.tag_name().name(), "script" | "foreignObject")),
        "SVG contains no active or foreign elements"
    );

    let summary = read_skill_summary(&dir.join("skills/encode-lesson/SKILL.md"))
        .expect("SKILL.md summary parses");
    assert_eq!(summary.name.as_deref(), Some("encode-lesson"));
    assert!(
        summary
            .description
            .as_deref()
            .is_some_and(|desc| !desc.is_empty()),
        "SKILL.md has non-empty description"
    );
}

#[test]
fn poteto_guard_installs_resolves_updates_settings_and_cleans_up_on_remove() {
    let temp = tempfile::tempdir().expect("temp home");
    let profile = Profile::resolve_with(
        Some(temp.path().to_path_buf()),
        Some("test".to_owned()),
        |_| None,
    )
    .expect("resolve test profile");
    let host = Arc::new(NoopHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(temp.path().join("state.db")).expect("open store");

    let source = Source::Dir(package_dir());
    let review = extensions.inspect(&source).expect("inspect dir package");
    assert_eq!(review.id, "poteto.poteto-guard");
    assert!(!review.runs_installer);

    let entry = extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install from Source::Dir with consent");
    assert_eq!(entry.id, "poteto.poteto-guard");
    assert!(entry.enabled);

    let enabled = extensions
        .enabled_packages()
        .expect("read enabled packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, "poteto.poteto-guard");
    let trusted_manifest = enabled[0].manifest.as_ref().expect("package hash trusted");
    assert_eq!(trusted_manifest.contributes.instructions.len(), 1);
    assert_eq!(trusted_manifest.contributes.skills.len(), 1);
    assert_eq!(trusted_manifest.contributes.subagents.len(), 1);
    assert_eq!(trusted_manifest.contributes.agent_hooks.len(), 1);

    let initial =
        get_package_settings(&extensions, &store, "poteto.poteto-guard").expect("default settings");
    assert_eq!(initial.settings.len(), 6);
    assert!(initial.settings.iter().all(|s| s.is_default));
    let find_val = |settings: &massorca_core_extensions::package_settings::PackageSettings, key| {
        settings
            .settings
            .iter()
            .find(|item| item.key == key)
            .expect("setting key exists")
            .value
            .clone()
    };
    assert_eq!(find_val(&initial, "instructions_enabled"), json!(true));
    assert_eq!(find_val(&initial, "skills_enabled"), json!(true));
    assert_eq!(find_val(&initial, "subagents_enabled"), json!(true));
    assert_eq!(find_val(&initial, "hooks_enabled"), json!(false));
    assert_eq!(find_val(&initial, "strict_guardrails"), json!(false));
    assert_eq!(find_val(&initial, "guard_mode"), json!("advisory"));

    let updated_hooks = set_package_setting(
        &extensions,
        &store,
        "poteto.poteto-guard",
        "hooks_enabled",
        json!(true),
    )
    .expect("enable hooks_enabled");
    assert_eq!(updated_hooks.value, json!(true));
    assert!(!updated_hooks.is_default);

    let updated_strict = set_package_setting(
        &extensions,
        &store,
        "poteto.poteto-guard",
        "strict_guardrails",
        json!(true),
    )
    .expect("enable strict_guardrails");
    assert_eq!(updated_strict.value, json!(true));

    let updated_mode = set_package_setting(
        &extensions,
        &store,
        "poteto.poteto-guard",
        "guard_mode",
        json!("strict"),
    )
    .expect("set guard_mode to strict");
    assert_eq!(updated_mode.value, json!("strict"));
    assert!(!updated_mode.is_default);

    let invalid_mode = set_package_setting(
        &extensions,
        &store,
        "poteto.poteto-guard",
        "guard_mode",
        json!("relaxed"),
    )
    .expect_err("reject invalid enum choice");
    assert_eq!(invalid_mode.code(), codes::SETTING_INVALID);

    let persisted = get_package_settings(&extensions, &store, "poteto.poteto-guard")
        .expect("read persisted settings");
    assert_eq!(find_val(&persisted, "hooks_enabled"), json!(true));
    assert_eq!(find_val(&persisted, "strict_guardrails"), json!(true));
    assert_eq!(find_val(&persisted, "guard_mode"), json!("strict"));

    let cleared = clear_package_settings(&store, "poteto.poteto-guard").expect("clear settings");
    assert_eq!(cleared, 3);
    assert!(
        store
            .list_settings(Some(&settings_owner("poteto.poteto-guard")))
            .expect("list owner settings")
            .is_empty()
    );

    let removed = extensions
        .remove("poteto.poteto-guard", false, false, None)
        .expect("remove installed package");
    assert_eq!(removed.id, "poteto.poteto-guard");
    assert!(removed.failures.is_empty());
    assert!(
        extensions
            .enabled_packages()
            .expect("list after removal")
            .is_empty()
    );
    assert!(!extensions.layout().resolve(&entry.path).exists());

    let lock_bytes = fs::read(extensions.layout().lock_path()).expect("read lockfile");
    let lock: Lockfile = serde_json::from_slice(&lock_bytes).expect("parse lockfile");
    assert!(lock.packages.is_empty());
}
