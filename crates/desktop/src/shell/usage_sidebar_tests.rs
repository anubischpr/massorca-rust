//! Element tests of the usage ring and its popover on the rail: a ring per account with a reading and nothing to turn on, no
//! ring for a host with usage off or without an account, the popover opened by hover after its delay, pinned by a click,
//! and closed once the pointer leaves a hover-opened one. A scripted handle stands in for the service, so no window opens.

use gpui::{
    Bounds, FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, Pixels, TestAppContext,
    VisualTestContext, point, px,
};
use massorca_protocol::methods::usage::{
    AccountUsage, UsageList, UsageParams, UsageState, UsageWindow, WindowKind,
};
use massorca_ui::tokens::{
    DURATION_BASE, DURATION_TOOLTIP_DELAY, SIZE_RAIL_BUTTON, SIZE_USAGE_RING, SPACE_2, SPACE_3,
};

use super::service_tests::{Rig, click, draw, rig};
use crate::model::usage::now_ms;
use crate::service::{Command, StoreUpdate};

const HOUR: i64 = 3_600_000;

/// An account whose 5-hour window is at `percent`, read a minute ago.
fn reading(kind: &str, id: &str, label: &str, percent: f64) -> AccountUsage {
    let mut account = AccountUsage::pending(kind, id, label);
    account.state = UsageState::Ok;
    account.fetched_at_ms = Some(now_ms() - 60_000);
    account.windows = vec![UsageWindow {
        window_minutes: Some(300),
        used_percent: Some(percent),
        resets_at_ms: Some(now_ms() + 2 * HOUR),
        ..UsageWindow::new(WindowKind::Session)
    }];
    account
}

/// The service offers usage (or not), and holds `usage` for this computer when it is given.
fn offer_usage(rig: &Rig, cx: &mut VisualTestContext, offered: bool, usage: Option<UsageList>) {
    rig.updates
        .send(StoreUpdate::UsageOffered(offered))
        .expect("the store listens");
    if let Some(usage) = usage {
        rig.updates
            .send(StoreUpdate::UsageResync(usage))
            .expect("the store listens");
    }
    cx.run_until_parked();
    draw(cx);
}

/// Clicks the first ring, which pins its popover open, and draws it so its rows are in the frame.
fn open_first_popover(cx: &mut VisualTestContext) {
    click(cx, "rail-usage-0");
    draw(cx);
}

/// Moves the pointer onto the first ring and draws the window, so the hover handlers see it.
fn hover_first_ring(cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds("rail-usage-0")
        .expect("the first ring is drawn");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    draw(cx);
}

/// Moves the pointer to the empty middle of the window, off the rail and the popover.
fn leave_rail(cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(point(px(700.), px(400.)), None, Modifiers::none());
    draw(cx);
}

#[gpui::test]
fn the_rail_shows_every_account_without_any_setting_to_turn_on(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let usage = UsageList::on(vec![
        reading("claude", "a-1", "work", 62.0),
        reading("codex", "a-2", "home", 35.0),
    ]);
    offer_usage(&rig, cx, true, Some(usage));
    assert!(
        cx.debug_bounds("rail-usage-0").is_some(),
        "the first account has a ring"
    );
    assert!(
        cx.debug_bounds("rail-usage-1").is_some(),
        "the second account has a ring"
    );
    assert!(
        cx.debug_bounds("rail-usage-2").is_none(),
        "no ring without an account"
    );
}

#[gpui::test]
fn the_popover_lists_each_window_of_an_account_and_has_no_switch(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    open_first_popover(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_some(),
        "the 5-hour window is listed"
    );
    assert!(
        cx.debug_bounds("usage-switch").is_none(),
        "usage has no switch to turn it off"
    );
}

#[gpui::test]
fn a_host_with_usage_off_or_no_account_shows_no_ring(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(&rig, cx, true, Some(UsageList::off()));
    assert!(
        cx.debug_bounds("rail-usage-0").is_none(),
        "an older host with usage off shows no ring"
    );
    offer_usage(&rig, cx, true, Some(UsageList::on(Vec::new())));
    assert!(
        cx.debug_bounds("rail-usage-0").is_none(),
        "a host with no agent account shows no ring"
    );
}

#[gpui::test]
fn a_service_without_usage_says_it_needs_a_newer_build(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(&rig, cx, false, None);
    assert!(
        cx.debug_bounds("rail-usage-0").is_some(),
        "the ring says so"
    );
    open_first_popover(cx);
    assert!(
        cx.debug_bounds("usage-headline").is_some(),
        "the sentence shows in the popover"
    );
}

#[gpui::test]
fn hovering_a_ring_opens_its_popover_after_the_tooltip_delay(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    hover_first_ring(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_none(),
        "the popover waits for the tooltip delay"
    );
    cx.executor().advance_clock(DURATION_TOOLTIP_DELAY);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_some(),
        "the popover opens after the delay"
    );
}

#[gpui::test]
fn a_hover_opened_popover_closes_once_the_pointer_has_left_the_ring(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    hover_first_ring(cx);
    cx.executor().advance_clock(DURATION_TOOLTIP_DELAY);
    cx.run_until_parked();
    draw(cx);
    leave_rail(cx);
    cx.executor().advance_clock(DURATION_BASE);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_none(),
        "the popover closes once the pointer has left the ring and the popover"
    );
}

#[gpui::test]
fn a_click_pins_the_popover_open_and_a_second_click_closes_it(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    open_first_popover(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_some(),
        "a click opens the popover"
    );
    leave_rail(cx);
    cx.executor().advance_clock(DURATION_BASE);
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("usage-window-0-0").is_some(),
        "a pinned popover stays open when the pointer leaves"
    );
    click(cx, "rail-usage-0");
    assert!(
        cx.debug_bounds("usage-window-0-0").is_none(),
        "a second click closes it"
    );
}

/// The laid-out bounds of the element with `selector`.
fn bounds_of(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"))
}

#[gpui::test]
fn a_loading_window_has_a_96_px_label_a_full_bar_and_a_120_px_reset(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(&rig, cx, true, None);
    open_first_popover(cx);
    let window = bounds_of(cx, "usage-loading-0");
    let label = bounds_of(cx, "usage-loading-0-label");
    let bar = bounds_of(cx, "usage-loading-0-bar");
    let reset = bounds_of(cx, "usage-loading-0-reset");
    assert_eq!(f32::from(label.size.width), 96.0, "the label line is 96 px");
    assert_eq!(
        f32::from(reset.size.width),
        120.0,
        "the reset line is 120 px"
    );
    assert_eq!(
        bar.size.width, window.size.width,
        "the bar fills the window's width"
    );
}

#[gpui::test]
fn the_more_caption_sits_12_px_below_the_last_window_shown(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut claude = reading("claude", "a-1", "work", 62.0);
    claude
        .windows
        .extend((0..4).map(|_| UsageWindow::new(WindowKind::Weekly)));
    offer_usage(&rig, cx, true, Some(UsageList::on(vec![claude])));
    open_first_popover(cx);
    let last = bounds_of(cx, "usage-window-0-3");
    let more = bounds_of(cx, "usage-more");
    let gap = f32::from(more.origin.y) - f32::from(last.origin.y + last.size.height);
    assert_eq!(gap, SPACE_3, "the caption sits 12 px below the last window");
}

#[gpui::test]
fn the_popover_top_lines_up_with_the_top_of_the_ring(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    // The rings sit at the foot of the rail, so a popover fits below the first ring only when more rings stand above
    // the last one.
    let usage = UsageList::on(vec![
        reading("claude", "a-1", "work", 62.0),
        reading("codex", "a-2", "home", 35.0),
        reading("claude", "a-3", "side", 10.0),
    ]);
    offer_usage(&rig, cx, true, Some(usage));
    open_first_popover(cx);
    cx.executor().advance_clock(DURATION_BASE);
    cx.run_until_parked();
    draw(cx);
    let item = bounds_of(cx, "rail-usage-0");
    let panel = bounds_of(cx, "popover-panel");
    let ring_top = f32::from(item.origin.y) + (SIZE_RAIL_BUTTON - SIZE_USAGE_RING) / 2.0;
    let viewport = cx.update(|window, _| f32::from(window.viewport_size().height));
    assert!(
        ring_top + f32::from(panel.size.height) + SPACE_2 <= viewport,
        "the popover fits below the ring, so the window does not snap it up"
    );
    assert_eq!(
        f32::from(panel.origin.y),
        ring_top,
        "the panel's top edge lines up with the ring's top edge, 2 px below the item's"
    );
}

#[gpui::test]
fn the_refresh_button_asks_the_service_to_read_the_ring_account_again(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let usage = UsageList::on(vec![reading("claude", "a-1", "work", 62.0)]);
    offer_usage(&rig, cx, true, Some(usage));
    open_first_popover(cx);
    click(cx, "icon-button:usage-refresh-0");
    let Some(Command::UsageRefresh { params, .. }) = rig.script.next() else {
        panic!("a usage.refresh call was expected");
    };
    assert_eq!(
        params,
        UsageParams {
            kind: Some("claude".into()),
            account: Some("a-1".into()),
        }
    );
}

#[gpui::test]
fn a_refresh_that_runs_blocks_a_second_one(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let usage = UsageList::on(vec![reading("claude", "a-1", "work", 62.0)]);
    offer_usage(&rig, cx, true, Some(usage));
    open_first_popover(cx);
    click(cx, "icon-button:usage-refresh-0");
    // Kept, so the service has not answered the first refresh and the ring stays busy.
    let first = rig.script.next();
    assert!(
        matches!(first, Some(Command::UsageRefresh { .. })),
        "the first refresh is asked"
    );
    click(cx, "icon-button:usage-refresh-0");
    assert!(
        rig.script.next().is_none(),
        "a busy refresh button asks for nothing"
    );
}

#[gpui::test]
fn the_refresh_button_is_busy_while_the_first_reading_loads(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(&rig, cx, true, None);
    open_first_popover(cx);
    click(cx, "icon-button:usage-refresh-0");
    assert!(
        rig.script.next().is_none(),
        "a busy refresh button asks for nothing"
    );
}

#[gpui::test]
fn the_refresh_button_is_enabled_again_once_the_service_answers(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let usage = UsageList::on(vec![reading("claude", "a-1", "work", 62.0)]);
    offer_usage(&rig, cx, true, Some(usage.clone()));
    open_first_popover(cx);
    click(cx, "icon-button:usage-refresh-0");
    let Some(Command::UsageRefresh { reply, .. }) = rig.script.next() else {
        panic!("a usage.refresh call was expected");
    };
    assert!(
        reply.send(Ok(usage)).is_ok(),
        "the refresh is still waiting"
    );
    cx.run_until_parked();
    draw(cx);
    click(cx, "icon-button:usage-refresh-0");
    assert!(
        matches!(rig.script.next(), Some(Command::UsageRefresh { .. })),
        "the button asks again once the service has answered"
    );
}

/// Presses and releases one key, so a focused Enter or Space reaches its element as a click.
fn press_key(cx: &mut VisualTestContext, key: &str) {
    let os = cx.update(|_, cx| cx.platform_info().os);
    let keystroke = Keystroke::parse_with_os(key, os).expect("a keystroke");
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}

#[gpui::test]
fn enter_on_the_popover_refresh_button_refreshes_the_ring(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let usage = UsageList::on(vec![reading("claude", "a-1", "work", 62.0)]);
    offer_usage(&rig, cx, true, Some(usage));
    open_first_popover(cx);
    let refresh = rig
        .shell
        .read_with(cx, |shell, _| shell.rail.usage_refresh_focus().clone());
    cx.update(|window, cx| window.focus(&refresh, cx));
    draw(cx);
    press_key(cx, "enter");
    assert!(
        matches!(rig.script.next(), Some(Command::UsageRefresh { .. })),
        "Enter on the rail's refresh handle asks the service to read the ring's account again"
    );
}

/// Focuses `handle` and draws, so the rail and the popover register their tab stops.
fn focus(cx: &mut VisualTestContext, handle: &FocusHandle) {
    cx.update(|window, cx| window.focus(handle, cx));
    draw(cx);
}

/// Moves focus one tab stop forward, or back with `backwards`, as Tab and Shift+Tab do, then draws.
fn tab_to(cx: &mut VisualTestContext, backwards: bool) {
    cx.update(|window, cx| {
        if backwards {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
    });
    draw(cx);
}

/// The handle the window holds focus on, if any.
fn focused(cx: &mut VisualTestContext) -> Option<FocusHandle> {
    cx.update(|window, cx| window.focused(cx))
}

#[gpui::test]
fn the_refresh_button_comes_before_the_footer_link_in_the_tab_order(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    open_first_popover(cx);
    let order = rig
        .shell
        .read_with(cx, |shell, _| shell.rail.popover_focus_order());
    let [refresh, link] = order.as_slice() else {
        panic!("a popover has two tab stops, found {}", order.len());
    };
    assert!(
        refresh.tab_stop && link.tab_stop,
        "refresh is a tab stop ({}), and so is the link ({})",
        refresh.tab_stop,
        link.tab_stop
    );
    assert!(
        refresh.tab_index < link.tab_index,
        "Refresh sorts before the link: {} then {}",
        refresh.tab_index,
        link.tab_index
    );
}

#[gpui::test]
fn tab_and_shift_tab_move_between_refresh_and_the_footer_link(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    offer_usage(
        &rig,
        cx,
        true,
        Some(UsageList::on(vec![reading("claude", "a-1", "work", 62.0)])),
    );
    open_first_popover(cx);
    let order = rig
        .shell
        .read_with(cx, |shell, _| shell.rail.popover_focus_order());
    let [refresh, link] = order.as_slice() else {
        panic!("a popover has two tab stops, found {}", order.len());
    };
    focus(cx, link);
    tab_to(cx, true);
    assert_eq!(
        focused(cx).as_ref(),
        Some(refresh),
        "Shift+Tab from the footer link reaches Refresh"
    );
    tab_to(cx, false);
    assert_eq!(
        focused(cx).as_ref(),
        Some(link),
        "Tab from Refresh reaches the footer link"
    );
}

#[gpui::test]
fn refreshing_an_errored_ring_clears_the_error_dot_and_banner_on_recovery(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let six_min_ago = now_ms() - 6 * 60_000;
    let mut errored = reading("antigravity", "host", "Antigravity", 3.0);
    errored.state = UsageState::Error;
    errored.error = Some("Antigravity usage is not available: the CLI timed out.".into());
    errored.windows_read_at_ms = Some(six_min_ago);
    errored.windows[0].name = Some("Gemini Models".into());

    offer_usage(&rig, cx, true, Some(UsageList::on(vec![errored])));
    assert!(
        cx.debug_bounds("usage-dot-danger").is_some(),
        "an errored ring draws the red danger dot"
    );
    open_first_popover(cx);
    assert!(
        cx.debug_bounds("usage-error").is_some(),
        "the popover shows the error banner while in error state"
    );

    // Click Refresh usage -> dispatches usage.refresh for antigravity/host.
    click(cx, "icon-button:usage-refresh-0");
    let Some(Command::UsageRefresh { params, reply }) = rig.script.next() else {
        panic!("a usage.refresh call was expected");
    };
    assert_eq!(
        params,
        UsageParams {
            kind: Some("antigravity".into()),
            account: Some("host".into()),
        }
    );

    // Service recovers and returns UsageState::Ok with fresh windows_read_at_ms and error: None.
    let mut recovered = reading("antigravity", "host", "Antigravity", 3.0);
    recovered.fetched_at_ms = Some(now_ms());
    recovered.windows_read_at_ms = Some(now_ms());
    recovered.windows[0].name = Some("Gemini Models".into());
    let answer = UsageList::on(vec![recovered]);
    rig.updates
        .send(StoreUpdate::UsageRefreshed(answer.clone()))
        .expect("the store listens");
    assert!(reply.send(Ok(answer)).is_ok(), "the refresh awaits reply");
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("usage-error").is_none(),
        "the error banner clears immediately after a successful manual refresh"
    );
    assert!(
        cx.debug_bounds("usage-dot-danger").is_none(),
        "the red danger dot clears immediately after a successful manual refresh"
    );
    let read_text = rig.shell.read_with(cx, |shell, _| {
        shell.model().snapshot().usage[0].read_text.clone()
    });
    assert_eq!(read_text, "just now");
}
