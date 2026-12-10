//! Verifies the `"Also writing in this folder: ..."` banner is absent from Workspaces session views.

use super::session_view_tests::{kind, s1, session_rig};
use crate::service::fixtures::agent;
use gpui::TestAppContext;

#[gpui::test]
fn a_session_that_shares_its_folder_draws_no_shared_folder_banner(cx: &mut TestAppContext) {
    let mut writer = agent("s2", "w1", 20);
    writer.title = Some("Docs pass".to_owned());
    let mut open = s1(false, None);
    open.shared_folder_with = vec!["s2".to_owned()];
    let (_rig, cx) = session_rig(cx, vec![kind(true)], vec![open, writer]);
    assert!(
        cx.debug_bounds("session-shared-folder").is_none(),
        "the shared-folder banner must not be shown in the session view"
    );
}

#[gpui::test]
fn a_session_alone_in_its_folder_draws_no_shared_folder_banner(cx: &mut TestAppContext) {
    let (_rig, cx) = session_rig(cx, vec![kind(true)], vec![s1(false, None)]);
    assert!(
        cx.debug_bounds("session-shared-folder").is_none(),
        "no shared-folder banner when alone in the folder"
    );
}
