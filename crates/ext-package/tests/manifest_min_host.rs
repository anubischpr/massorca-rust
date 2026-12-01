//! The minimum host a package needs (`requires.massorca`): checked before the strict parse, so a package written for a
//! newer MassOrca is refused as such, and never as an invalid manifest.

use massorca_ext_package::manifest::{check_min_host, host_version};
use massorca_ext_package::{Error, codes, parse};
use semver::Version;
use serde_json::{Value, json};

/// A valid package that needs `requires` of MassOrca.
fn base(requires: &str) -> Value {
    json!({
        "id": "massorca.sticky-wall",
        "name": "Sticky Wall",
        "version": "1.2.0",
        "publisher": "massorca",
        "description": "Notes on a wall, shared with your agents.",
        "api": "1.0",
        "requires": { "massorca": requires },
        "surfaces": ["desktop"],
        "modes": ["workspaces"],
        "main": "main.js"
    })
}

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("test JSON serializes")
}

fn version(text: &str) -> Version {
    Version::parse(text).expect("a test version")
}

#[test]
fn a_requirement_the_host_meets_passes_the_check_and_parses() {
    let bytes = bytes(&base(">=0.1.0"));
    check_min_host(&bytes, &version("0.1.0")).expect("the host meets it");
    parse(&bytes).expect("the manifest parses");
}

#[test]
fn a_requirement_the_host_does_not_meet_is_refused_as_too_new() {
    let refusal = check_min_host(&bytes(&base(">=0.2.0")), &version("0.1.0"))
        .expect_err("the host is too old");
    assert_eq!(refusal.code(), codes::MIN_HOST_NOT_MET);
    assert_eq!(
        refusal.to_string(),
        "this package needs MassOrca >=0.2.0; this host runs 0.1.0"
    );

    // The strict parse of this build refuses the same way, and names this build's version.
    let error = parse(&bytes(&base(">=99.0.0"))).expect_err("this build is older");
    assert!(matches!(error, Error::MinHostNotMet { .. }), "{error:?}");
    assert_eq!(
        error.to_string(),
        format!(
            "this package needs MassOrca >=99.0.0; this host runs {}",
            host_version()
        )
    );
}

#[test]
fn an_unknown_field_with_an_unmet_requirement_is_refused_as_too_new_not_invalid() {
    let mut value = base(">=99.0.0");
    value["run_env"] = json!({ "mode": "sandbox" });
    let error = parse(&bytes(&value)).expect_err("this build is older");
    assert!(matches!(error, Error::MinHostNotMet { .. }), "{error:?}");
}

#[test]
fn an_unknown_field_with_a_met_requirement_stays_invalid() {
    let mut value = base(">=0.1.0");
    value["run_env"] = json!({ "mode": "sandbox" });
    let error = parse(&bytes(&value)).expect_err("unknown fields are refused");
    assert!(matches!(error, Error::InvalidManifest(_)), "{error:?}");
}

#[test]
fn an_unparseable_requirement_falls_through_to_the_strict_parse() {
    let value = base("not a version");
    check_min_host(&bytes(&value), &version("0.1.0")).expect("the check leaves it to the parse");
    let Err(Error::InvalidManifest(problems)) = parse(&bytes(&value)) else {
        panic!("the strict parse reports the requirement");
    };
    assert!(
        problems
            .iter()
            .any(|problem| problem.path == "/requires/massorca"),
        "{problems:?}"
    );
}

#[test]
fn a_missing_requirement_falls_through_to_the_strict_parse() {
    let mut value = base(">=0.1.0");
    value.as_object_mut().expect("an object").remove("requires");
    check_min_host(&bytes(&value), &version("0.1.0")).expect("there is nothing to check");
    let error = parse(&bytes(&value)).expect_err("requires is required");
    assert!(matches!(error, Error::InvalidManifest(_)), "{error:?}");
}

#[test]
fn a_requirement_that_is_not_an_object_falls_through_to_the_strict_parse() {
    let mut value = base(">=0.1.0");
    value["requires"] = json!(">=99.0.0");
    check_min_host(&bytes(&value), &version("0.1.0")).expect("there is nothing to check");
    let error = parse(&bytes(&value)).expect_err("requires is an object");
    assert!(matches!(error, Error::InvalidManifest(_)), "{error:?}");
}

#[test]
fn bytes_that_are_not_json_fall_through_to_the_strict_parse() {
    check_min_host(b"{ not json", &version("0.1.0")).expect("there is nothing to check");
    let error = parse(b"{ not json").expect_err("not JSON");
    assert!(matches!(error, Error::InvalidManifest(_)), "{error:?}");
}

#[test]
fn a_pre_release_build_meets_the_requirements_of_its_release_line() {
    check_min_host(&bytes(&base(">=0.1.0")), &version("0.1.0-dev")).expect("a dev build of 0.1.0");
    check_min_host(&bytes(&base(">=0.1.0")), &version("0.2.0-rc.1")).expect("a candidate of 0.2.0");
    let refusal = check_min_host(&bytes(&base(">=0.3.0")), &version("0.2.0-rc.1"))
        .expect_err("0.2.0 is below 0.3.0");
    assert_eq!(
        refusal.to_string(),
        "this package needs MassOrca >=0.3.0; this host runs 0.2.0-rc.1"
    );
}
