//! Standalone integration tests for the `expo.expo` plain-vanilla extension package.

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
use massorca_ext_package::manifest::settings::{SettingSection, SettingType};
use massorca_ext_package::manifest::{
    self, Surface, WorldVersion, check_files_present, check_min_host, host_version,
};
use massorca_ext_package::permission::{PermissionKind, PermissionScope};
use massorca_profile::Profile;
use roxmltree::Document;
use serde_json::json;

#[derive(Default)]
struct StubHost;

impl ProgramResolver for StubHost {
    fn resolve(&self, _binary: &str) -> Option<PathBuf> {
        None
    }
}

impl CommandRunner for StubHost {
    fn run(&self, _argv: &[String], _log: &Path, _timeout: Duration) -> io::Result<Exit> {
        Ok(Exit {
            code: Some(0),
            timed_out: false,
        })
    }
}

fn package_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/extensions/expo.expo")
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut Vec<String>) {
    let entries = fs::read_dir(current).expect("read package directory");
    for entry in entries {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            collect_relative_files(root, &path, out);
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .expect("relative to root")
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}

#[test]
fn expo_package_manifest_assets_and_skill_validate() {
    let dir = package_dir();
    let manifest_bytes = fs::read(dir.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("min host satisfied");
    let parsed = manifest::parse(&manifest_bytes).expect("manifest::parse");
    let problems = manifest::validate(&parsed);
    assert!(
        problems.is_empty(),
        "manifest::validate problems: {problems:?}"
    );

    let manifest = manifest::load(&manifest_bytes).expect("manifest::load");
    assert_eq!(manifest.id, "expo.expo");
    assert_eq!(manifest.publisher, "expo");
    assert_eq!(manifest.api, WorldVersion { major: 1, minor: 0 });
    assert_eq!(manifest.surfaces, vec![Surface::Desktop]);
    assert_eq!(manifest.modes, vec!["workspaces".to_owned()]);
    assert!(manifest.contributes.agent_hooks.is_empty());

    let mut files = Vec::new();
    collect_relative_files(&dir, &dir, &mut files);
    check_files_present(&manifest, files.iter().map(String::as_str))
        .expect("all manifest-referenced files exist");

    assert!(has_process_permission(&manifest));
    let process_perm = manifest
        .permissions
        .iter()
        .find(|perm| perm.kind == PermissionKind::Process)
        .expect("process permission declared");
    assert_eq!(
        process_perm.scope,
        Some(PermissionScope::Process(vec!["npx".to_owned()]))
    );

    assert_eq!(manifest.contributes.mcp_servers.len(), 1);
    let server = &manifest.contributes.mcp_servers[0];
    assert_eq!(server.id, "expo-mcp");
    assert_eq!(
        server.command,
        vec!["npx".to_owned(), "-y".to_owned(), "expo-mcp".to_owned()]
    );
    assert!(is_valid_mcp_argv(&server.command));

    assert_eq!(manifest.contributes.instructions.len(), 1);
    assert_eq!(manifest.contributes.instructions[0].id, "expo-workflow");
    assert_eq!(manifest.contributes.skills.len(), 1);
    assert_eq!(manifest.contributes.skills[0].id, "expo-dev");

    let expected_settings = [
        ("mcp_enabled", SettingType::Boolean, json!(true)),
        ("instructions_enabled", SettingType::Boolean, json!(true)),
        ("skills_enabled", SettingType::Boolean, json!(true)),
        ("eas_enabled", SettingType::Boolean, json!(false)),
        ("default_platform", SettingType::Enum, json!("all")),
    ];
    assert_eq!(manifest.contributes.settings.len(), expected_settings.len());
    for (setting, (key, kind, default)) in manifest
        .contributes
        .settings
        .iter()
        .zip(expected_settings.iter())
    {
        assert_eq!(setting.key, *key);
        assert_eq!(setting.value_type, *kind);
        assert_eq!(setting.section, SettingSection::Basic);
        assert_eq!(setting.default, *default);
    }
    assert_eq!(
        manifest.contributes.settings[4].choices.as_deref(),
        Some(
            &[
                "all".to_owned(),
                "ios".to_owned(),
                "android".to_owned(),
                "web".to_owned(),
            ][..]
        )
    );

    let upstream = fs::read_to_string(dir.join("UPSTREAM.md")).expect("read UPSTREAM.md");
    assert!(upstream.contains("https://github.com/expo/expo"));
    assert!(upstream.contains("8fd6cc86c0890b29127cac3d547745ada6a3fb1b"));

    let svg_text = fs::read_to_string(dir.join("media/icon.svg")).expect("read icon.svg");
    let doc = Document::parse(&svg_text).expect("valid SVG XML");
    let root = doc.root_element();
    assert_eq!(root.tag_name().name(), "svg");
    assert_eq!(
        root.tag_name().namespace(),
        Some("http://www.w3.org/2000/svg")
    );
    let forbidden = [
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
    for node in doc.descendants().filter(|node| node.is_element()) {
        assert!(
            !forbidden.contains(&node.tag_name().name()),
            "forbidden SVG element <{}>",
            node.tag_name().name()
        );
        for attr in node.attributes() {
            assert!(
                !attr.name().starts_with("on"),
                "forbidden SVG event attribute {}",
                attr.name()
            );
        }
    }

    let skill_summary = read_skill_summary(&dir.join("skills/expo-dev/SKILL.md"))
        .expect("read_skill_summary returns Some");
    assert_eq!(skill_summary.name.as_deref(), Some("expo-dev"));
    assert!(
        skill_summary
            .description
            .as_deref()
            .is_some_and(|desc| !desc.is_empty())
    );
    assert!(!skill_summary.disable_slash_command);
}

#[test]
fn expo_package_install_settings_and_removal_cleanup() {
    let temp = tempfile::tempdir().expect("temp home");
    let profile = Profile::resolve_with(
        Some(temp.path().to_path_buf()),
        Some("test".to_owned()),
        |_| None,
    )
    .expect("profile");
    let host = Arc::new(StubHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(temp.path().join("state.db")).expect("open store");

    let source = Source::Dir(package_dir());
    let review = extensions.inspect(&source).expect("inspect dir source");
    extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install expo.expo");

    let enabled = extensions.enabled_packages().expect("enabled_packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, "expo.expo");
    assert!(enabled[0].root.join("extension.json").is_file());
    let installed_manifest = enabled[0].manifest.as_ref().expect("trusted manifest");
    assert_eq!(installed_manifest.id, "expo.expo");

    let initial = get_package_settings(&extensions, &store, "expo.expo").expect("initial settings");
    assert_eq!(initial.id, "expo.expo");
    assert_eq!(initial.settings.len(), 5);
    assert!(initial.settings.iter().all(|item| item.is_default));

    let eas = set_package_setting(&extensions, &store, "expo.expo", "eas_enabled", json!(true))
        .expect("set eas_enabled");
    assert_eq!(eas.value, json!(true));
    assert!(!eas.is_default);

    let mcp = set_package_setting(
        &extensions,
        &store,
        "expo.expo",
        "mcp_enabled",
        json!(false),
    )
    .expect("set mcp_enabled");
    assert_eq!(mcp.value, json!(false));
    assert!(!mcp.is_default);

    let platform = set_package_setting(
        &extensions,
        &store,
        "expo.expo",
        "default_platform",
        json!("ios"),
    )
    .expect("set default_platform");
    assert_eq!(platform.value, json!("ios"));
    assert!(!platform.is_default);

    let bad_platform = set_package_setting(
        &extensions,
        &store,
        "expo.expo",
        "default_platform",
        json!("windows"),
    )
    .expect_err("invalid enum choice rejected");
    assert_eq!(bad_platform.code(), codes::SETTING_INVALID);

    let unknown_key =
        set_package_setting(&extensions, &store, "expo.expo", "nonexistent", json!(true))
            .expect_err("unknown setting rejected");
    assert_eq!(unknown_key.code(), codes::SETTING_UNKNOWN);

    let updated = get_package_settings(&extensions, &store, "expo.expo").expect("updated settings");
    let find_val = |key: &str| {
        updated
            .settings
            .iter()
            .find(|item| item.key == key)
            .expect("setting exists")
            .value
            .clone()
    };
    assert_eq!(find_val("mcp_enabled"), json!(false));
    assert_eq!(find_val("instructions_enabled"), json!(true));
    assert_eq!(find_val("skills_enabled"), json!(true));
    assert_eq!(find_val("eas_enabled"), json!(true));
    assert_eq!(find_val("default_platform"), json!("ios"));

    let removed = extensions
        .remove("expo.expo", false, false, None)
        .expect("remove expo.expo");
    assert_eq!(removed.id, "expo.expo");
    assert!(removed.failures.is_empty());

    let cleared = clear_package_settings(&store, "expo.expo").expect("clear_package_settings");
    assert_eq!(cleared, 3);

    assert!(
        extensions
            .enabled_packages()
            .expect("enabled_packages after remove")
            .is_empty()
    );
    assert!(
        !extensions.layout().package_root("expo.expo").exists(),
        "package directory removed"
    );
    assert!(
        store
            .list_settings(Some(&settings_owner("expo.expo")))
            .expect("list settings after clear")
            .is_empty()
    );
    let after_remove =
        get_package_settings(&extensions, &store, "expo.expo").expect_err("not installed");
    assert_eq!(after_remove.code(), codes::NOT_INSTALLED);
}
