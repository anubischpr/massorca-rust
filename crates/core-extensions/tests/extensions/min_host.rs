//! A package that needs a newer MassOrca than this host: refused at install, update and rollback, and listed with its
//! reason when it is already installed.

use std::fs;

use massorca_core_extensions::installed_agent_kinds;
use massorca_core_extensions::source::canonical_sha256;
use massorca_ext_package::codes::MIN_HOST_NOT_MET;
use massorca_ext_package::manifest::host_version;
use serde_json::{Value, json};

use crate::fakes::FakeHost;
use crate::fixture::{agent_package, package_files, write_dir};
use crate::service::{Setup, setup};

/// The kit package `acme.kit` at `version`, which needs `requires` of MassOrca.
fn needing(version: &str, requires: &str) -> Value {
    let mut manifest = agent_package("acme", "kit", "kit");
    manifest["version"] = json!(version);
    manifest["requires"]["massorca"] = json!(requires);
    manifest
}

/// The message of the refusal this build gives a package that needs `requires`.
fn refusal(requires: &str) -> String {
    format!(
        "this package needs MassOrca {requires}; this host runs {}",
        host_version()
    )
}

fn first_entry(s: &Setup) -> Value {
    s.lock_json().expect("the lockfile")["packages"][0].clone()
}

/// Writes `manifest` into the unpacked folder at `path`, and records the folder's new hash on the lock entry at
/// `pointer`, so the files still match the lockfile and only the manifest differs from what was installed.
fn replace_manifest(s: &Setup, path: &str, pointer: &str, manifest: &Value) {
    let files = package_files(manifest);
    write_dir(&s.service.layout().resolve(path), &files);
    let hash = canonical_sha256(&files);
    let mut lock = s.lock_json().expect("the lockfile");
    let entry = lock.pointer_mut(pointer).expect("the lock entry");
    entry["sha256"] = json!(hash);
    entry["files_sha256"] = json!(hash);
    fs::write(s.service.layout().lock_path(), lock.to_string()).expect("the lockfile");
}

#[test]
fn a_package_that_needs_a_newer_host_is_refused_before_its_review_and_install() {
    let s = setup(FakeHost::new());
    let source = s.package_dir("kit", &needing("1.2.0", ">=99.0.0"));
    let error = s
        .service
        .inspect(&source)
        .expect_err("the review refuses it");
    assert_eq!(error.code(), MIN_HOST_NOT_MET);
    assert_eq!(error.to_string(), refusal(">=99.0.0"));

    // Without a consent, the install still reports the refusal, not a missing review.
    let error = s
        .service
        .install(&source, None, false, None)
        .expect_err("the install refuses it");
    assert_eq!(error.code(), MIN_HOST_NOT_MET);
    assert!(s.lock_json().is_none(), "nothing is recorded");
}

#[test]
fn an_installed_package_the_host_no_longer_meets_is_listed_with_its_reason() {
    let s = setup(FakeHost::new());
    let kit = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&kit, false)
        .expect("the host meets it, so it installs");
    let path = first_entry(&s)["path"].as_str().expect("a path").to_owned();
    replace_manifest(&s, &path, "/packages/0", &needing("1.2.0", ">=99.0.0"));

    let listed = s
        .service
        .list()
        .expect("a package the host no longer meets never fails the list");
    let problem = listed[0]
        .problem
        .as_ref()
        .expect("the package has its reason");
    assert_eq!(problem.code, MIN_HOST_NOT_MET);
    assert_eq!(problem.message, refusal(">=99.0.0"));
    assert!(
        listed[0].installed.is_some(),
        "its lockfile record still shows"
    );
    assert!(
        listed[0].agents.is_empty(),
        "nothing it contributes is read"
    );

    let item = s.service.get("acme.kit").expect("an item");
    assert_eq!(
        item.problem.map(|problem| problem.code).as_deref(),
        Some(MIN_HOST_NOT_MET)
    );

    let kinds = installed_agent_kinds(&s.profile).expect("the agent kinds");
    assert_eq!(kinds.len(), 1, "{kinds:?}");
    assert!(kinds[0].path.is_none(), "the kind file is not read");
    let error = kinds[0]
        .error
        .as_ref()
        .expect("the kind says why it is unusable");
    assert_eq!(error.code, MIN_HOST_NOT_MET);
    assert_eq!(error.message, refusal(">=99.0.0"));
}

#[test]
fn an_update_to_a_package_the_host_does_not_meet_is_refused_and_changes_nothing() {
    let s = setup(FakeHost::new());
    let kit = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&kit, false).expect("installs");
    let before = first_entry(&s);

    // The recorded source folder now holds the newer package, which the update reads first.
    s.package_dir("kit", &needing("1.3.0", ">=99.0.0"));
    let error = s
        .service
        .update("acme.kit", None, None)
        .expect_err("the update is refused");
    assert_eq!(error.code(), MIN_HOST_NOT_MET);
    assert_eq!(first_entry(&s), before, "the lockfile entry is unchanged");
}

#[test]
fn a_rollback_to_a_version_the_host_no_longer_meets_is_refused() {
    let s = setup(FakeHost::new());
    let kit = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&kit, false).expect("installs 1.2.0");
    let newer = s.package_dir("kit", &needing("1.3.0", ">=0.1.0"));
    let consent = s.service.inspect(&newer).expect("inspect").consent;
    s.service
        .update("acme.kit", Some(&consent), None)
        .expect("updates to 1.3.0, keeping 1.2.0");
    let kept = first_entry(&s)["previous"]["path"]
        .as_str()
        .expect("the kept folder")
        .to_owned();
    replace_manifest(
        &s,
        &kept,
        "/packages/0/previous",
        &needing("1.2.0", ">=99.0.0"),
    );

    let error = s
        .service
        .rollback("acme.kit", None)
        .expect_err("this host cannot run the kept version");
    assert_eq!(error.code(), MIN_HOST_NOT_MET);
    assert_eq!(error.to_string(), refusal(">=99.0.0"));
}

#[test]
fn a_package_the_host_does_not_meet_can_be_disabled_but_not_enabled() {
    let s = setup(FakeHost::new());
    let kit = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&kit, false)
        .expect("the host meets it, so it installs");
    let path = first_entry(&s)["path"].as_str().expect("a path").to_owned();
    replace_manifest(&s, &path, "/packages/0", &needing("1.2.0", ">=99.0.0"));

    s.service
        .set_enabled("acme.kit", false)
        .expect("disabling is always allowed");
    let error = s
        .service
        .set_enabled("acme.kit", true)
        .expect_err("this host cannot run the package");
    assert_eq!(error.code(), MIN_HOST_NOT_MET);
    assert_eq!(error.to_string(), refusal(">=99.0.0"));
    assert_eq!(
        first_entry(&s)["enabled"],
        false,
        "the refused enable changes nothing"
    );
}
