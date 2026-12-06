//! The Git row of Settings > Sources and integrations draws the state the service answered (GIT-01).
//! Each answer goes through the store as the bridge sends it, and the row is checked through the
//! selector of its state; the words and sentences of each state are tested in the model.

use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::service::GitStatus as ServiceGitStatus;

use super::settings_tests::{Rig, click, draw, paired_host, settings_rig};
use crate::model::hosts::host_state;
use crate::service::{HostLink, Refusal, StoreUpdate};

const STATE_SELECTORS: [&str; 5] = [
    "settings-git-not-checked",
    "settings-git-present",
    "settings-git-missing",
    "settings-git-too-old",
    "settings-git-unknown",
];

/// Sends one answer of the service through the store, and draws the page again.
fn answer(rig: &Rig, cx: &mut VisualTestContext, git: Result<Option<ServiceGitStatus>, Refusal>) {
    rig._updates
        .send(StoreUpdate::ServiceGit(git))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

/// The Git row draws the control of `expected` and no other state's control.
fn assert_only_drawn(cx: &mut VisualTestContext, expected: &str) {
    for selector in STATE_SELECTORS {
        assert_eq!(
            cx.debug_bounds(selector).is_some(),
            selector == expected,
            "{selector} is drawn only for {expected}"
        );
    }
}

#[gpui::test]
fn the_git_row_draws_the_state_the_service_answered(cx: &mut TestAppContext) {
    let (rig, cx) = settings_rig(cx);
    click(cx, "settings-nav-Sources");
    assert_only_drawn(cx, "settings-git-not-checked");

    answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        })),
    );
    assert_only_drawn(cx, "settings-git-present");

    answer(&rig, cx, Ok(Some(ServiceGitStatus::Missing)));
    assert_only_drawn(cx, "settings-git-missing");

    answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::TooOld {
            version: "2.20.1".to_owned(),
            required: "2.25.0".to_owned(),
        })),
    );
    assert_only_drawn(cx, "settings-git-too-old");

    answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::Unknown {
            reason: "git --version timed out".to_owned(),
        })),
    );
    assert_only_drawn(cx, "settings-git-unknown");

    answer(&rig, cx, Ok(None));
    assert_only_drawn(cx, "settings-git-unknown");

    answer(&rig, cx, Err(Refusal::unavailable("the service went away")));
    assert_only_drawn(cx, "settings-git-unknown");
}

const HOST_GIT_SELECTORS: [&str; 5] = [
    "settings-host-git-vps-not-checked",
    "settings-host-git-vps-present",
    "settings-host-git-vps-missing",
    "settings-host-git-vps-too-old",
    "settings-host-git-vps-unknown",
];

fn host_git_answer(
    rig: &Rig,
    cx: &mut VisualTestContext,
    result: Result<Option<ServiceGitStatus>, Refusal>,
) {
    rig._updates
        .send(StoreUpdate::HostGit {
            name: "vps".to_owned(),
            result,
        })
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

fn assert_only_host_git_drawn(cx: &mut VisualTestContext, expected: Option<&str>) {
    for selector in HOST_GIT_SELECTORS {
        assert_eq!(
            cx.debug_bounds(selector).is_some(),
            expected == Some(selector),
            "{selector} drawn check failed for expected={expected:?}"
        );
    }
}

fn vps_helper(rig: &Rig, cx: &VisualTestContext) -> Option<String> {
    rig.shell.read_with(cx, |shell, cx| {
        let entry = shell
            .store
            .read(cx)
            .state()
            .hosts
            .iter()
            .find(|entry| entry.record.name == "vps")
            .expect("vps host present");
        host_state(entry, std::time::Instant::now()).settings_helper()
    })
}

#[gpui::test]
fn paired_host_rows_show_reported_git_status_for_each_state(cx: &mut TestAppContext) {
    let (rig, cx) = settings_rig(cx);
    rig._updates
        .send(StoreUpdate::HostsResync(vec![paired_host("vps")]))
        .expect("the store listens");
    rig._updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".to_owned(),
            link: HostLink::Connected {
                server: "vps-server".to_owned(),
                version: "0.1.0".to_owned(),
            },
        })
        .expect("the store listens");
    cx.run_until_parked();
    click(cx, "settings-nav-Hosts");
    draw(cx);

    assert!(cx.debug_bounds("settings-host-vps").is_some());
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-not-checked"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git: Not checked")
    );

    host_git_answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::Present {
            version: "2.49.0".to_owned(),
        })),
    );
    assert!(cx.debug_bounds("settings-host-vps").is_some());
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-present"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git 2.49.0 installed")
    );

    host_git_answer(&rig, cx, Ok(Some(ServiceGitStatus::Missing)));
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-missing"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git: Not installed")
    );

    host_git_answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::TooOld {
            version: "2.20.1".to_owned(),
            required: "2.25.0".to_owned(),
        })),
    );
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-too-old"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git 2.20.1: Too old (needs 2.25.0)")
    );

    host_git_answer(
        &rig,
        cx,
        Ok(Some(ServiceGitStatus::Unknown {
            reason: "git --version timed out".to_owned(),
        })),
    );
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-unknown"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git: Unknown (git --version timed out)")
    );

    // Older host that omits ServiceInfo.git (`git: None`).
    host_git_answer(&rig, cx, Ok(None));
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-unknown"));
    assert_eq!(
        vps_helper(&rig, cx).as_deref(),
        Some("vps-server 0.1.0 · Git: Not reported (update host)")
    );

    host_git_answer(&rig, cx, Err(Refusal::unavailable("the service went away")));
    assert_only_host_git_drawn(cx, Some("settings-host-git-vps-unknown"));

    // Disconnect clears the host's Git status while keeping the host row itself.
    rig._updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".to_owned(),
            link: HostLink::Reconnecting {
                reason: "The host is unreachable: timed out".to_owned(),
                attempt: 1,
                retry_at: std::time::Instant::now() + std::time::Duration::from_secs(10),
            },
        })
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("settings-host-vps").is_some());
    assert_only_host_git_drawn(cx, None);
}
