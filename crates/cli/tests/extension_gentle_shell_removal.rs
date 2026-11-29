//! Removing Gentle Shell keeps the user's data (decision 0155): its removal runs npm, which removes the program only, and
//! never its own `self-uninstall`, which deletes the isolated home and the launcher config by default. The argv check is
//! the proof: the fake npm never touches a home folder, so the test cannot observe one.

mod extension_support;
mod harness;

use extension_support::Host;
use serde_json::json;

const GENTLE_SHELL: &str = "catalogue:massorca.gentle-shell";
const GENTLE_SHELL_ID: &str = "massorca.gentle-shell";

#[test]
fn removing_gentle_shell_runs_npm_uninstall_and_never_self_uninstall() {
    let host = Host::new();
    let installed = host.json(&[
        "extension",
        "install",
        GENTLE_SHELL,
        "--yes",
        "--yes-run-installer",
    ]);
    assert_eq!(
        installed["cli"][0]["installed_by_package"], true,
        "{installed}"
    );

    let removed = host.json(&[
        "extension",
        "remove",
        GENTLE_SHELL_ID,
        "--uninstall-cli",
        "--yes",
    ]);
    assert_eq!(removed["cli"][0]["action"], "ran", "{removed}");
    assert_eq!(
        removed["cli"][0]["command"],
        json!(["npm", "uninstall", "-g", "gentle-pi"]),
        "{removed}"
    );
    assert!(!host.has_cli("gentle-shell"), "the program is removed");
}
