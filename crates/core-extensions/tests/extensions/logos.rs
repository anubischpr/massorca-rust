//! The bundled agents' logos are served from the built-in catalogue, byte for byte as the desktop's agent marks.

use crate::fakes::FakeHost;
use crate::service::setup;

#[test]
fn each_bundled_agent_logo_is_served_as_the_ui_agent_mark() {
    let s = setup(FakeHost::new());
    let cases: [(&str, &str, &[u8]); 4] = [
        (
            "massorca.claude",
            "media/icon.svg",
            &include_bytes!("../../../ui/assets/agents/claude.svg")[..],
        ),
        (
            "massorca.codex",
            "media/icon.svg",
            &include_bytes!("../../../ui/assets/agents/codex.svg")[..],
        ),
        (
            "massorca.antigravity",
            "media/icon.png",
            &include_bytes!("../../../ui/assets/agents/antigravity.png")[..],
        ),
        (
            "massorca.gentle-shell",
            "media/icon.png",
            &include_bytes!("../../../ui/assets/agents/gentle-shell.png")[..],
        ),
    ];
    for (id, path, expected) in cases {
        assert_eq!(s.service.asset(id, path).expect("served"), expected, "{id}");
    }
}

#[test]
fn each_bundled_tool_logo_is_served_from_its_package_and_its_source_note_is_not() {
    let s = setup(FakeHost::new());
    let cases: [(&str, &[u8]); 3] = [
        (
            "massorca.git",
            &include_bytes!("../../../../packages/tools/massorca.git/media/icon.svg")[..],
        ),
        (
            "massorca.gh",
            &include_bytes!("../../../../packages/tools/massorca.gh/media/icon.svg")[..],
        ),
        (
            "massorca.node",
            &include_bytes!("../../../../packages/tools/massorca.node/media/icon.svg")[..],
        ),
    ];
    for (id, expected) in cases {
        assert_eq!(
            s.service.asset(id, "media/icon.svg").expect("served"),
            expected,
            "{id}"
        );
        // Only listed images are served, so the provenance note stays inside the package.
        assert!(s.service.asset(id, "media/ICON-SOURCE.md").is_err(), "{id}");
    }
}
