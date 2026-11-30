//! How conversation ids are read.

use crate::history;

#[test]
fn ids_split_into_kind_home_and_session_and_malformed_ones_are_refused() {
    assert_eq!(
        history::parse_id("claude/default/abc"),
        Some(("claude", "default", "abc"))
    );
    for id in [
        "claude/default/../x",
        "claude/default/",
        "claude/default/a:b",
        "claude\\default\\x",
        "claude/default/x/y",
        "",
    ] {
        assert_eq!(history::parse_id(id), None, "{id}");
    }
}
