//! Reinstall and removal refuse what an older build left behind: a self-uninstall, an outdated built-in install, and a busy
//! agent (decision 0155). Every test runs on the fake host, so no vendor command runs.

use massorca_core_extensions::source::{Files, Source, canonical_sha256};
use massorca_core_extensions::{HookError, codes};
use massorca_ext_package::manifest::agent::CliOs;
use serde_json::{Value, json};

use crate::builtin_refresh::outdated_gentle_shell;
use crate::fakes::FakeHost;
use crate::service::{Setup, setup};

fn windows(host: FakeHost) -> Setup {
    let mut s = setup(host);
    s.service = s.service.with_os(Some(CliOs::Windows));
    s
}

fn git() -> Source {
    Source::Catalogue("massorca.git".to_owned())
}

fn busy(_: &str) -> Result<(), HookError> {
    Err(HookError::new("agent.busy", "a kit session is live"))
}

/// The files of an installed folder, keyed by their path from the folder with `/` separators, as the install hashes them.
fn folder_files(root: &std::path::Path) -> Files {
    fn walk(root: &std::path::Path, dir: &std::path::Path, files: &mut Files) {
        for entry in std::fs::read_dir(dir).expect("the folder") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                walk(root, &path, files);
            } else {
                let key = path
                    .strip_prefix(root)
                    .expect("a file inside the folder")
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                files.insert(key, std::fs::read(&path).expect("a file"));
            }
        }
    }
    let mut files = Files::new();
    walk(root, root, &mut files);
    files
}

/// Rewrites the uninstall command that the stored manifest of `id` declares for `os`, as an older build left it. The folder
/// is rehashed, so the install still reads as intact and the test reaches the refusal rather than the tamper check.
fn rewrite_stored_uninstall(s: &Setup, id: &str, os: CliOs, argv: &[&str]) {
    let mut lock: Value = s.lock_json().expect("the lockfile");
    let entry = lock["packages"]
        .as_array_mut()
        .expect("the packages")
        .iter_mut()
        .find(|entry| entry["id"] == id)
        .expect("the package");
    let dir = s
        .service
        .layout()
        .resolve(entry["path"].as_str().expect("a path"));
    let mut files = folder_files(&dir);
    assert!(
        canonical_sha256(&files)
            .eq_ignore_ascii_case(entry["files_sha256"].as_str().expect("a folder hash")),
        "the folder hashes as the lockfile says"
    );
    let mut manifest: Value =
        serde_json::from_slice(&files["extension.json"]).expect("the manifest");
    let os_name = match os {
        CliOs::Windows => "windows",
        CliOs::Linux => "linux",
        CliOs::Macos => "macos",
    };
    let steps = manifest["contributes"]["hostPrograms"][0]["cli"]["uninstall"]
        .as_array_mut()
        .expect("the uninstall steps");
    let step = steps
        .iter_mut()
        .find(|step| step["os"] == os_name)
        .expect("a step for this system");
    step["command"] = json!(argv);
    let text = manifest.to_string();
    std::fs::write(dir.join("extension.json"), &text).expect("the stored manifest is written");
    files.insert("extension.json".to_owned(), text.into_bytes());
    entry["files_sha256"] = json!(canonical_sha256(&files));
    std::fs::write(s.service.layout().lock_path(), lock.to_string())
        .expect("the lockfile is written");
}

#[test]
fn a_reinstall_refuses_a_self_uninstall_that_an_older_build_stored() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    rewrite_stored_uninstall(
        &s,
        "massorca.git",
        CliOs::Windows,
        &["git", "self-uninstall", "--yes"],
    );
    let refused = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect_err("refused");
    assert_eq!(
        refused.code(),
        codes::PROGRAM_REINSTALL_REFUSED,
        "{refused}"
    );
    assert!(
        s.host
            .runs()
            .iter()
            .all(|argv| !argv.iter().any(|part| part == "self-uninstall")),
        "{:?}",
        s.host.runs()
    );
}

#[test]
fn a_removal_never_runs_a_self_uninstall_that_an_older_build_stored() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let argv = ["git", "self-uninstall", "--yes"];
    rewrite_stored_uninstall(&s, "massorca.git", CliOs::Windows, &argv);
    let command: Vec<String> = argv.iter().map(|part| (*part).to_owned()).collect();
    let fingerprint = massorca_core_extensions::review::uninstall_fingerprint(&[command]);
    let before = s.host.runs().len();
    s.service
        .remove("massorca.git", false, true, Some(&fingerprint))
        .expect("the package is removed");
    assert!(
        s.host.runs()[before..]
            .iter()
            .all(|run| !run.iter().any(|part| part == "self-uninstall")),
        "{:?}",
        s.host.runs()
    );
}

#[test]
fn a_reinstall_is_refused_while_a_guard_refuses_a_removal() {
    let s = windows(FakeHost::new());
    s.install(&git(), true).expect("installs");
    let review = s
        .service
        .review_program_reinstall("massorca.git", "git")
        .expect("reviews");
    let _guard = s.service.register_remove_guard("agents", busy);
    let before = s.host.runs().len();
    let refused = s
        .service
        .reinstall_program("massorca.git", "git", Some(&review.consent))
        .expect_err("busy");
    assert_eq!(refused.code(), "agent.busy", "{refused}");
    assert_eq!(s.host.runs().len(), before, "no uninstall ran");
}

#[test]
fn an_outdated_built_in_is_refused_until_refresh_builtins_brings_it_up_to_date() {
    let s = windows(FakeHost::new().with_program("gentle-shell"));
    outdated_gentle_shell(&s, |entry| {
        entry["cli"] = json!([{
            "agent": "gentle-shell",
            "binary": "gentle-shell",
            "detected_before_install": false,
            "installed_by_package": true
        }]);
    });
    let refused = s
        .service
        .review_program_reinstall("massorca.gentle-shell", "gentle-shell")
        .expect_err("refused");
    assert_eq!(
        refused.code(),
        codes::PROGRAM_REINSTALL_REFUSED,
        "{refused}"
    );
    assert!(refused.to_string().contains("older"), "{refused}");
    assert!(s.host.runs().is_empty(), "{:?}", s.host.runs());
}
