//! Integration tests for the `gentleman.engram` plain-vanilla extension package.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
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
    self, Surface, check_files_present, check_min_host, host_version,
};
use massorca_ext_package::permission::{PermissionKind, PermissionScope};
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
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("packages")
        .join("extensions")
        .join("gentleman.engram")
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut BTreeSet<String>) {
    for entry in fs::read_dir(current).expect("read package directory") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        if path.is_dir() {
            collect_relative_files(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .expect("relative to root")
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel);
        }
    }
}

#[test]
fn manifest_validates_files_svg_skill_and_mcp_permissions() {
    let dir = package_dir();
    let manifest_bytes = fs::read(dir.join("extension.json")).expect("read extension.json");

    check_min_host(&manifest_bytes, &host_version()).expect("meets host version");
    let parsed = manifest::parse(&manifest_bytes).expect("manifest parses");
    let problems = manifest::validate(&parsed);
    assert!(problems.is_empty(), "unexpected problems: {problems:?}");
    let loaded = manifest::load(&manifest_bytes).expect("manifest loads");

    let mut files = BTreeSet::new();
    collect_relative_files(&dir, &dir, &mut files);
    check_files_present(&loaded, files.iter().map(String::as_str))
        .expect("all referenced files exist");

    assert_eq!(loaded.id, "gentleman.engram");
    assert_eq!(loaded.publisher, "gentleman");
    assert_eq!(loaded.api.to_string(), "1.0");
    assert_eq!(loaded.surfaces, vec![Surface::Desktop]);
    assert_eq!(loaded.modes, vec!["workspaces".to_owned()]);
    assert!(loaded.contributes.agent_hooks.is_empty());

    assert_eq!(loaded.contributes.instructions.len(), 1);
    assert_eq!(loaded.contributes.instructions[0].id, "memory-protocol");
    assert_eq!(loaded.contributes.skills.len(), 1);
    assert_eq!(loaded.contributes.skills[0].id, "memory-hygiene");
    assert_eq!(loaded.contributes.mcp_servers.len(), 1);
    assert_eq!(loaded.contributes.mcp_servers[0].id, "engram-mcp");
    assert_eq!(
        loaded.contributes.mcp_servers[0].command,
        vec!["engram".to_owned(), "mcp".to_owned()]
    );

    assert!(has_process_permission(&loaded));
    assert!(is_valid_mcp_argv(
        &loaded.contributes.mcp_servers[0].command
    ));
    assert_eq!(
        secret_access(&loaded),
        SecretAccess::Named(vec!["ENGRAM_AUTH_TOKEN".to_owned()])
    );
    let process_perm = loaded
        .permissions
        .iter()
        .find(|p| p.kind == PermissionKind::Process)
        .expect("process permission");
    assert_eq!(
        process_perm.scope,
        Some(PermissionScope::Process(vec!["engram".to_owned()]))
    );

    let keys: Vec<&str> = loaded
        .contributes
        .settings
        .iter()
        .map(|setting| setting.key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec![
            "server_url",
            "auth_token_ref",
            "instructions_enabled",
            "skills_enabled",
            "mcp_enabled",
            "auto_capture_enabled",
        ]
    );

    let svg = fs::read_to_string(dir.join("media/icon.svg")).expect("read icon.svg");
    let svg_doc = roxmltree::Document::parse(&svg).expect("valid svg xml");
    let root = svg_doc.root_element();
    assert_eq!(root.tag_name().name(), "svg");
    assert_eq!(
        root.tag_name().namespace(),
        Some("http://www.w3.org/2000/svg")
    );
    assert!(
        !svg_doc
            .descendants()
            .any(|node| node.is_element() && node.tag_name().name() == "script"),
        "svg must not contain script elements"
    );

    let skill = read_skill_summary(&dir.join("skills/memory-hygiene/SKILL.md"))
        .expect("read memory-hygiene SKILL.md");
    assert_eq!(skill.name.as_deref(), Some("memory-hygiene"));
    assert!(
        skill
            .description
            .as_deref()
            .is_some_and(|desc| !desc.trim().is_empty())
    );

    let upstream = fs::read_to_string(dir.join("UPSTREAM.md")).expect("read UPSTREAM.md");
    assert!(upstream.contains("https://github.com/Gentleman-Programming/engram"));
    assert!(upstream.contains("11521f4f3776db6d94dc17c11731bad35b71c7bc"));

    for rel in &files {
        if rel.ends_with(".md") || rel.ends_with(".json") || rel.ends_with(".svg") {
            let text = fs::read_to_string(dir.join(rel)).expect("read text file");
            assert!(
                !text.contains("hook-runner"),
                "{rel} must not contain hook-runner"
            );
            assert!(
                !text.contains("C:\\Users")
                    && !text.contains("/Users/")
                    && !text.contains("/home/"),
                "{rel} must not contain personal paths"
            );
        }
    }
}

#[test]
fn install_from_dir_enables_package_manages_settings_and_removes_cleanly() {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("create home");
    let profile =
        Profile::resolve_with(Some(home), Some("test".to_owned()), |_| None).expect("profile");
    let host = Arc::new(NoopHost);
    let extensions = Extensions::new(&profile, host.clone(), host);
    let store = Store::open(temp.path().join("state.db")).expect("open store");

    let source = Source::Dir(package_dir());
    let review = extensions.inspect(&source).expect("inspect package");
    assert_eq!(review.id, "gentleman.engram");
    assert!(!review.runs_installer);
    assert_eq!(review.mcp_servers.len(), 1);
    assert_eq!(review.mcp_servers[0].id, "engram-mcp");

    let entry = extensions
        .install(&source, Some(&review.consent), false, None)
        .expect("install from dir");
    assert_eq!(entry.id, "gentleman.engram");
    assert!(entry.enabled);

    let enabled = extensions.enabled_packages().expect("enabled packages");
    assert_eq!(enabled.len(), 1);
    assert_eq!(enabled[0].id, "gentleman.engram");
    assert_eq!(enabled[0].version, "0.1.0");
    assert!(enabled[0].root.join("extension.json").is_file());
    assert!(enabled[0].manifest.is_ok());

    let initial =
        get_package_settings(&extensions, &store, "gentleman.engram").expect("initial settings");
    assert_eq!(initial.settings.len(), 6);
    assert!(initial.settings.iter().all(|item| item.is_default));
    let setting = |key: &str| {
        initial
            .settings
            .iter()
            .find(|item| item.key == key)
            .expect("setting exists")
    };
    assert_eq!(setting("server_url").value, json!(""));
    assert_eq!(setting("auth_token_ref").value, json!(""));
    assert_eq!(setting("instructions_enabled").value, json!(true));
    assert_eq!(setting("skills_enabled").value, json!(true));
    assert_eq!(setting("mcp_enabled").value, json!(true));
    assert_eq!(setting("auto_capture_enabled").value, json!(true));

    let plaintext = "sk-live-do-not-echo-this-secret";
    let rejected = set_package_setting(
        &extensions,
        &store,
        "gentleman.engram",
        "auth_token_ref",
        json!(plaintext),
    )
    .expect_err("plaintext secret must be rejected");
    assert_eq!(rejected.code(), codes::SETTING_INVALID);
    assert!(!rejected.to_string().contains(plaintext));

    let token_ref = set_package_setting(
        &extensions,
        &store,
        "gentleman.engram",
        "auth_token_ref",
        json!("ENGRAM_AUTH_TOKEN"),
    )
    .expect("valid vault secret name accepted");
    assert_eq!(token_ref.value, json!("ENGRAM_AUTH_TOKEN"));
    assert!(!token_ref.is_default);

    let url = set_package_setting(
        &extensions,
        &store,
        "gentleman.engram",
        "server_url",
        json!("https://engram.example.com"),
    )
    .expect("server_url updated");
    assert_eq!(url.value, json!("https://engram.example.com"));
    assert!(!url.is_default);

    let capture = set_package_setting(
        &extensions,
        &store,
        "gentleman.engram",
        "auto_capture_enabled",
        json!(false),
    )
    .expect("auto_capture_enabled updated");
    assert_eq!(capture.value, json!(false));

    let updated =
        get_package_settings(&extensions, &store, "gentleman.engram").expect("updated settings");
    assert_eq!(
        updated
            .settings
            .iter()
            .find(|item| item.key == "auth_token_ref")
            .expect("auth_token_ref")
            .value,
        json!("ENGRAM_AUTH_TOKEN")
    );
    assert_eq!(
        updated
            .settings
            .iter()
            .find(|item| item.key == "server_url")
            .expect("server_url")
            .value,
        json!("https://engram.example.com")
    );

    let removed_ids = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&removed_ids);
    let _listener = extensions.register_remove_listener("test", move |pkg| {
        log.lock().expect("lock").push(pkg.id.clone());
    });

    let pkg_root = extensions.layout().resolve(&entry.path);
    assert!(pkg_root.exists());

    let removed = extensions
        .remove("gentleman.engram", false, false, None)
        .expect("remove package");
    assert_eq!(removed.id, "gentleman.engram");
    assert!(removed.failures.is_empty());
    assert_eq!(
        *removed_ids.lock().expect("lock"),
        vec!["gentleman.engram".to_owned()]
    );
    assert!(!pkg_root.exists());
    assert!(
        extensions
            .enabled_packages()
            .expect("enabled after removal")
            .is_empty()
    );

    let cleared = clear_package_settings(&store, "gentleman.engram").expect("clear settings");
    assert_eq!(cleared, 3);
    assert!(
        store
            .list_settings(Some(&settings_owner("gentleman.engram")))
            .expect("list owner settings")
            .is_empty()
    );
}
