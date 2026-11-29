//! Removing Gentle Shell keeps the user's data (decision 0155): its removal runs npm, which removes the program only, and
//! never its own `self-uninstall`, which deletes the isolated home and the launcher config by default.

mod extension_support;
mod harness;

use std::fs;

use extension_support::Host;
use serde_json::json;

const GENTLE_SHELL: &str = "catalogue:massorca.gentle-shell";
const GENTLE_SHELL_ID: &str = "massorca.gentle-shell";

#[test]
fn removing_gentle_shell_keeps_its_isolated_home_and_launcher_config() {
    let host = Host::new();
    // The fake npm never touches this folder, so the command check below is what rules out `self-uninstall`.
    let home = tempfile::tempdir().expect("a fake home");
    let folder = home.path().join(".gentle-shell");
    let session = folder.join("agent").join("session.json");
    let config = folder.join("config.json");
    fs::create_dir_all(session.parent().expect("a folder")).expect("the isolated home");
    fs::write(&session, "{\"chat\":\"kept\"}").expect("a session");
    fs::write(&config, "{\"home\":\"kept\"}").expect("the launcher config");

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
    assert_eq!(
        fs::read_to_string(&session).expect("the session stays"),
        "{\"chat\":\"kept\"}"
    );
    assert_eq!(
        fs::read_to_string(&config).expect("the launcher config stays"),
        "{\"home\":\"kept\"}"
    );
}
