//! Automation owner wire shapes (AUTO-08): the owner and its classification, the list's orphan count, the expected
//! owner on run and edit, what an older peer sends or receives, and the owner token.

use massorca_protocol::capabilities;
use massorca_protocol::codes;
use massorca_protocol::methods::automations::{
    AutomationFencedRef, AutomationList, AutomationOwner, AutomationOwnerHost,
    AutomationOwnerState, AutomationOwnership, AutomationRunNowParams,
};
use serde_json::json;

fn ssh_owner(generation: Option<i64>) -> AutomationOwner {
    AutomationOwner {
        authority: "0123abcd".to_owned(),
        host: AutomationOwnerHost::Ssh {
            target: "build-box".to_owned(),
            generation,
        },
        revision: 3,
    }
}

#[test]
fn the_capability_and_conflict_codes_are_documented() {
    assert_eq!(capabilities::AUTOMATION_OWNERS, "automation-owners/1");
    assert_eq!(
        capabilities::AUTOMATION_OWNER_FENCE,
        "automation-owner-fence/1"
    );
    assert_eq!(codes::AUTOMATION_OWNER_CHANGED, "automation.owner_changed");
    assert_eq!(
        codes::AUTOMATION_SSH_TARGET_REMOVED,
        "automation.ssh_target_removed"
    );
    assert_eq!(
        codes::AUTOMATION_FENCING_REQUIRED,
        "automation.fencing_required"
    );
    assert_eq!(
        codes::AUTOMATION_DESTINATION_INVALID,
        "automation.destination_invalid"
    );
}

#[test]
fn an_ownership_uses_the_documented_names() {
    let ownership = AutomationOwnership {
        owner: ssh_owner(Some(2)),
        state: AutomationOwnerState::Orphan,
        reason_code: Some(codes::AUTOMATION_SSH_TARGET_REMOVED.to_owned()),
        reason: Some("its SSH target is not registered".to_owned()),
    };
    let value = serde_json::to_value(&ownership).unwrap();
    assert_eq!(
        value,
        json!({
            "owner": {
                "authority": "0123abcd",
                "host": {"kind": "ssh", "target": "build-box", "generation": 2},
                "revision": 3
            },
            "state": "orphan",
            "reason_code": "automation.ssh_target_removed",
            "reason": "its SSH target is not registered"
        })
    );
    assert_eq!(
        serde_json::from_value::<AutomationOwnership>(value).unwrap(),
        ownership
    );
}

#[test]
fn a_host_kind_or_state_this_build_does_not_know_decodes_as_unknown() {
    let ownership: AutomationOwnership = serde_json::from_value(json!({
        "owner": {"authority": "x", "host": {"kind": "satellite", "orbit": 3}, "revision": 1},
        "state": "drifting"
    }))
    .unwrap();
    assert_eq!(ownership.owner.host, AutomationOwnerHost::Unknown);
    assert_eq!(ownership.state, AutomationOwnerState::Unknown);
}

#[test]
fn an_older_service_list_has_no_orphans() {
    let list: AutomationList = serde_json::from_value(json!({"automations": []})).unwrap();
    assert_eq!(list.orphan_count, 0);
}

#[test]
fn an_older_client_run_now_is_a_plain_selector() {
    let params: AutomationRunNowParams =
        serde_json::from_value(json!({"automation": "nightly"})).unwrap();
    assert_eq!(params.expected_owner, None);
    assert_eq!(
        serde_json::to_value(&params).unwrap(),
        json!({"automation": "nightly"})
    );
}

#[test]
fn an_older_client_enable_disable_or_remove_is_a_plain_selector() {
    let params: AutomationFencedRef =
        serde_json::from_value(json!({"automation": "nightly"})).unwrap();
    assert_eq!(params.expected_owner, None);
    assert_eq!(
        serde_json::to_value(&params).unwrap(),
        json!({"automation": "nightly"})
    );
    let fenced = AutomationFencedRef {
        automation: "nightly".to_owned(),
        expected_owner: Some(ssh_owner(Some(2))),
    };
    let value = serde_json::to_value(&fenced).unwrap();
    assert_eq!(value["expected_owner"]["revision"], 3);
    assert_eq!(
        serde_json::from_value::<AutomationFencedRef>(value).unwrap(),
        fenced
    );
}

#[test]
fn the_owner_token_round_trips() {
    let this_host = AutomationOwner {
        authority: "0123abcd".to_owned(),
        host: AutomationOwnerHost::ThisHost,
        revision: 1,
    };
    assert_eq!(this_host.token(), "0123abcd/this_host/1");
    assert_eq!(
        AutomationOwner::parse_token("0123abcd/this_host/1"),
        Some(this_host)
    );
    for owner in [ssh_owner(Some(2)), ssh_owner(None)] {
        assert_eq!(AutomationOwner::parse_token(&owner.token()), Some(owner));
    }
    assert_eq!(ssh_owner(None).token(), "0123abcd/ssh/build-box/-/3");
    for bad in [
        "",
        "0123abcd",
        "/this_host/1",
        "0123abcd/this_host/x",
        "0123abcd/ssh//1/1",
        "0123abcd/ssh/box/two/1",
        "0123abcd/elsewhere/1",
    ] {
        assert_eq!(AutomationOwner::parse_token(bad), None, "{bad}");
    }
}

#[test]
fn every_owner_token_round_trips_including_unknown_hosts_and_slashes() {
    let owners = [
        AutomationOwner {
            authority: "0123abcd".to_owned(),
            host: AutomationOwnerHost::Unknown,
            revision: 4,
        },
        AutomationOwner {
            authority: "odd/authority%".to_owned(),
            host: AutomationOwnerHost::Ssh {
                target: "team/build-box%2F".to_owned(),
                generation: Some(5),
            },
            revision: 6,
        },
        AutomationOwner {
            authority: "a/b".to_owned(),
            host: AutomationOwnerHost::ThisHost,
            revision: 1,
        },
    ];
    for owner in owners {
        let token = owner.token();
        assert_eq!(AutomationOwner::parse_token(&token), Some(owner), "{token}");
    }
    assert_eq!(
        ssh_owner(Some(2)).token(),
        "0123abcd/ssh/build-box/2/3",
        "a plain id is written as it is"
    );
    for bad in [
        "0123abcd/ssh/box%/1/1",
        "0123abcd/ssh/box%41/1/1",
        "%zz/this_host/1",
    ] {
        assert_eq!(AutomationOwner::parse_token(bad), None, "{bad}");
    }
}
