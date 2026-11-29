//! A host that was never given its build's command reference refuses to place or refresh the bundled skill, and places nothing
//! (SKL-04): a copy without commands would send the agent that loads it to commands it cannot name. This test binary never
//! sets a reference, so every test here sees the host a missing reference leaves.

use std::fs;
use std::path::PathBuf;

use massorca_core_extensions::skills::{
    PlacementAgent, PlacementError, PlacementStore, find_bundled, install_bundled, refresh_bundled,
};
use tempfile::TempDir;

/// A fake home and profile with nothing placed in them.
struct Host {
    _temp: TempDir,
    home: PathBuf,
    staging: PathBuf,
    store: PlacementStore,
}

fn host() -> Host {
    let temp = TempDir::new().expect("a temporary folder");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("the fake home");
    let profile = temp.path().join("profile").join("skills");
    Host {
        staging: profile.join("bundled"),
        store: PlacementStore::new(profile.join("placements.json")),
        home,
        _temp: temp,
    }
}

/// Whether the placement error is the refusal for a host without a command reference.
fn names_the_command_reference(error: &PlacementError) -> bool {
    matches!(
        error,
        PlacementError::Unsupported { reason, .. } if reason.contains("command reference")
    )
}

#[test]
fn placing_without_a_command_reference_is_refused_and_places_nothing() {
    let host = host();
    let skill = find_bundled("massorca").expect("MassOrca ships the massorca skill");
    let error = install_bundled(
        &host.home,
        &host.store,
        &host.staging,
        skill,
        &[PlacementAgent::Claude],
    )
    .expect_err("a host without a command reference places nothing");
    assert!(
        names_the_command_reference(&error),
        "the refusal names the missing command reference: {error:?}"
    );
    assert!(
        !host.home.join(".claude/skills/massorca").exists(),
        "no agent folder is written"
    );
    assert!(
        !host.staging.join("massorca").exists(),
        "no staging folder is written"
    );
}

#[test]
fn refreshing_without_a_command_reference_is_refused_before_the_placement_is_looked_at() {
    let host = host();
    let skill = find_bundled("massorca").expect("MassOrca ships the massorca skill");
    let error = refresh_bundled(&host.home, &host.store, &host.staging, skill)
        .expect_err("a host without a command reference refreshes nothing");
    assert!(
        names_the_command_reference(&error),
        "the refusal names the missing command reference, not that nothing is placed: {error:?}"
    );
}
