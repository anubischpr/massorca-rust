//! The Keyboard shortcuts popover (A108): its Settings link stays below the rows, which scroll, with the full table open.

use gpui::TestAppContext;

use super::service_tests::{draw, rig};

#[gpui::test]
fn the_settings_link_stays_below_the_full_table(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, cx| {
        shell.model.toggle_shortcut_list();
        cx.notify();
    });
    draw(cx);
    let rows = cx
        .debug_bounds("shortcut-list-rows")
        .expect("the rows are drawn");
    let link = cx
        .debug_bounds("shortcut-list-settings")
        .expect("the Settings link is drawn");
    let viewport = cx.update(|window, _| window.viewport_size());
    assert!(
        link.origin.y >= rows.bottom(),
        "the link sits below the rows, outside their scroll area"
    );
    assert!(
        link.bottom() <= viewport.height,
        "the link is inside the window with the full table open"
    );
}
