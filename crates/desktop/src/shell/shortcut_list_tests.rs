//! The Keyboard shortcuts popover (A108): its Settings link stays below the scrolling body, so it is in view with the full
//! table open.

use gpui::TestAppContext;

use super::service_tests::{draw, rig};

#[gpui::test]
fn the_settings_link_stays_below_the_scrolling_body_with_the_full_table(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, cx| {
        shell.model.toggle_shortcut_list();
        cx.notify();
    });
    draw(cx);
    let body = cx
        .debug_bounds("popover-body")
        .expect("the scrolling body is drawn");
    let link = cx
        .debug_bounds("shortcut-list-settings")
        .expect("the Settings link is drawn");
    let viewport = cx.update(|window, _| window.viewport_size());
    assert!(
        link.origin.y >= body.bottom(),
        "the link sits below the scrolling body, not inside it"
    );
    assert!(
        link.bottom() <= viewport.height,
        "the link is inside the window with the full table open"
    );
}

#[gpui::test]
fn the_full_table_caps_the_panel_at_480_px_and_its_body_scrolls(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.shell.update(cx, |shell, cx| {
        shell.model.toggle_shortcut_list();
        cx.notify();
    });
    draw(cx);
    let panel = cx
        .debug_bounds("popover-panel")
        .expect("the panel is drawn");
    let body = cx
        .debug_bounds("popover-body")
        .expect("the scrolling body is drawn");
    let rows = cx
        .debug_bounds("shortcut-list-rows")
        .expect("the rows are drawn");
    let link = cx
        .debug_bounds("shortcut-list-settings")
        .expect("the Settings link is drawn");
    assert!(
        panel.size.height <= gpui::px(480.0),
        "the panel caps at the artboard's 480 px"
    );
    assert!(
        rows.size.height > body.size.height,
        "the full table is taller than the body, so the body scrolls"
    );
    assert!(
        link.bottom() <= panel.bottom(),
        "the pinned Settings link stays inside the capped panel"
    );
}

#[gpui::test]
fn the_shortcut_key_opens_the_list_and_a_second_press_closes_it(cx: &mut TestAppContext) {
    let (_rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.update(|window, _| window.activate_window());
    // Mod+/ works on every platform; Ctrl+Shift+/ also works off macOS, for use from a terminal (A108).
    let keys: &[&str] = if cfg!(target_os = "macos") {
        &["cmd-/"]
    } else {
        &["ctrl-/", "ctrl-shift-/"]
    };
    for key in keys {
        draw(cx);
        assert!(
            cx.debug_bounds("popover-panel").is_none(),
            "the list starts closed"
        );
        cx.simulate_keystrokes(key);
        draw(cx);
        assert!(
            cx.debug_bounds("popover-panel").is_some(),
            "{key} opens the list"
        );
        cx.simulate_keystrokes(key);
        draw(cx);
        assert!(
            cx.debug_bounds("popover-panel").is_none(),
            "{key} closes the list again"
        );
    }
}
