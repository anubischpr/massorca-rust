//! Automation owners over the wire (AUTO-08): each automation shows its owner, the list counts its orphans with their
//! reasons, a run or an edit that echoes another owner is refused with a typed conflict, an orphan never runs, and a
//! re-registered SSH target adopts its automations again. SSH targets are seeded in the store: registering one from a
//! client belongs to AUTO-09.

use std::path::Path;

use massorca_client::Client;
use massorca_core_store::{OwnerHost, Store, now_ms};
use massorca_protocol::codes;
use massorca_protocol::methods::automations::{
    Automation, AutomationFencedRef, AutomationOwner, AutomationOwnerHost, AutomationOwnerState,
    AutomationRunNowParams, AutomationRunsParams, AutomationUpdateParams,
};

use super::automations::{create_params, folder_project, update_of};
use super::common::{connect, profile, remote_code, start, stop, temp_home};

fn store_of(home: &Path) -> Store {
    Store::open(profile(home, "default").store_path()).expect("the store")
}

async fn created(client: &Client, home: &Path) -> Automation {
    folder_project(client, home, "app").await;
    client
        .automation_create(&create_params("app", "Morning PRs"))
        .await
        .expect("automation.create")
}

fn run_expecting(automation: &str, owner: Option<AutomationOwner>) -> AutomationRunNowParams {
    AutomationRunNowParams {
        automation: automation.to_owned(),
        expected_owner: owner,
    }
}

fn fenced(automation: &str, owner: Option<AutomationOwner>) -> AutomationFencedRef {
    AutomationFencedRef {
        automation: automation.to_owned(),
        expected_owner: owner,
    }
}

async fn shown(client: &Client, automation: &str) -> Automation {
    client
        .automation_show(&super::automations::reference(automation))
        .await
        .expect("automation.show")
}

async fn run_count(client: &Client, automation: &str) -> usize {
    client
        .automation_runs(&AutomationRunsParams {
            automation: automation.to_owned(),
            limit: None,
            before: None,
        })
        .await
        .expect("automation.runs")
        .runs
        .len()
}

fn owner_of(automation: &Automation) -> AutomationOwner {
    automation.owner.clone().expect("an owner").owner
}

#[tokio::test]
async fn an_automation_is_owned_by_this_service_and_the_list_counts_no_orphans() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;

    let ownership = automation.owner.clone().expect("an owner");
    assert_eq!(ownership.state, AutomationOwnerState::Owned);
    assert_eq!(ownership.reason_code, None);
    assert_eq!(ownership.owner.host, AutomationOwnerHost::ThisHost);
    assert_eq!(ownership.owner.revision, 1);
    let host_id = store_of(home.path()).service_host_id().unwrap();
    assert_eq!(ownership.owner.authority, host_id);

    let list = client.automation_list().await.expect("automation.list");
    assert_eq!(list.orphan_count, 0);
    assert_eq!(list.automations, vec![automation]);
    stop(running).await;
}

#[tokio::test]
async fn a_run_or_an_edit_echoing_another_owner_is_refused_and_changes_nothing() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let seen = owner_of(&automation);

    let stale = AutomationOwner {
        revision: seen.revision + 1,
        ..seen.clone()
    };
    let elsewhere = AutomationOwner {
        authority: "another-service".to_owned(),
        ..seen.clone()
    };
    for owner in [stale.clone(), elsewhere] {
        let refused = client
            .automation_run_now_expecting(&run_expecting(&automation.id, Some(owner)))
            .await
            .expect_err("another owner is refused");
        assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    }
    let removed_target = AutomationOwner {
        host: AutomationOwnerHost::Ssh {
            target: "build-box".to_owned(),
            generation: Some(1),
        },
        ..seen.clone()
    };
    let refused = client
        .automation_run_now_expecting(&run_expecting(&automation.id, Some(removed_target)))
        .await
        .expect_err("an unregistered target is refused");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_SSH_TARGET_REMOVED);
    assert_eq!(run_count(&client, &automation.id).await, 0, "nothing ran");

    let refused = client
        .automation_update(&AutomationUpdateParams {
            name: Some("Renamed".to_owned()),
            expected_owner: Some(stale),
            ..update_of(&automation.id)
        })
        .await
        .expect_err("an edit with another owner is refused");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    let shown = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect("automation.show");
    assert_eq!(shown.name, "Morning PRs", "the edit changed nothing");

    let edited = client
        .automation_update(&AutomationUpdateParams {
            name: Some("Renamed".to_owned()),
            expected_owner: Some(seen.clone()),
            ..update_of(&automation.id)
        })
        .await
        .expect("the owner it saw is accepted");
    assert_eq!(edited.name, "Renamed");
    assert_eq!(owner_of(&edited), seen, "an edit keeps the owner");
    stop(running).await;
}

#[tokio::test]
async fn an_orphan_is_listed_with_its_reason_and_an_older_client_cannot_run_it() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    store_of(home.path())
        .set_automation_owner(
            &automation.id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            },
        )
        .unwrap();

    let list = client.automation_list().await.expect("automation.list");
    assert_eq!(list.orphan_count, 1);
    let ownership = list.automations[0].owner.clone().expect("an owner");
    assert_eq!(ownership.state, AutomationOwnerState::Orphan);
    assert_eq!(
        ownership.reason_code.as_deref(),
        Some(codes::AUTOMATION_SSH_TARGET_REMOVED)
    );
    assert!(ownership.reason.is_some());
    assert_eq!(ownership.owner.revision, 2);

    // An older client sends only the selector: its owner is the one the service has now, and an orphan never runs.
    let refused = client
        .automation_run_now(&super::automations::reference(&automation.id))
        .await
        .expect_err("an orphan never runs");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_SSH_TARGET_REMOVED);
    assert_eq!(run_count(&client, &automation.id).await, 0);
    stop(running).await;
}

#[tokio::test]
async fn a_changed_generation_needs_fencing_and_an_owner_spanning_hosts_is_an_invalid_destination()
{
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let store = store_of(home.path());
    store.register_ssh_target("build-box", now_ms()).unwrap();
    let ssh = |generation| OwnerHost::Ssh {
        target: "build-box".to_owned(),
        generation: Some(generation),
    };

    store.set_automation_owner(&automation.id, &ssh(1)).unwrap();
    let refused = client
        .automation_run_now(&super::automations::reference(&automation.id))
        .await
        .expect_err("its project is on this host");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_DESTINATION_INVALID);

    store.set_automation_owner(&automation.id, &ssh(7)).unwrap();
    let shown = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect("automation.show");
    let ownership = shown.owner.clone().expect("an owner");
    assert_eq!(
        ownership.reason_code.as_deref(),
        Some(codes::AUTOMATION_SSH_GENERATION_CHANGED)
    );
    let refused = client
        .automation_run_now_expecting(&run_expecting(&automation.id, Some(ownership.owner)))
        .await
        .expect_err("a changed generation needs fencing");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_FENCING_REQUIRED);
    assert_eq!(run_count(&client, &automation.id).await, 0);
    stop(running).await;
}

#[tokio::test]
async fn a_re_registered_target_adopts_its_automation_again_with_a_new_revision() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let store = store_of(home.path());
    store.register_ssh_target("build-box", now_ms()).unwrap();
    store
        .set_automation_owner(
            &automation.id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: Some(1),
            },
        )
        .unwrap();
    store.remove_ssh_target("build-box", now_ms()).unwrap();
    let before = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect("automation.show");
    assert_eq!(
        before
            .owner
            .clone()
            .expect("an owner")
            .reason_code
            .as_deref(),
        Some(codes::AUTOMATION_SSH_TARGET_REMOVED)
    );

    assert_eq!(store.register_ssh_target("build-box", now_ms()).unwrap(), 2);
    let after = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect("automation.show");
    let owner = owner_of(&after);
    assert_eq!(
        owner.host,
        AutomationOwnerHost::Ssh {
            target: "build-box".to_owned(),
            generation: Some(2),
        }
    );
    assert_eq!(owner.revision, owner_of(&before).revision + 1);
    // The project still lives on this host, so the re-adopted owner spans two hosts until AUTO-09 places it.
    assert_eq!(
        after
            .owner
            .clone()
            .expect("an owner")
            .reason_code
            .as_deref(),
        Some(codes::AUTOMATION_WORKSPACE_SPANS_HOSTS)
    );
    let refused = client
        .automation_run_now_expecting(&run_expecting(&automation.id, Some(owner_of(&before))))
        .await
        .expect_err("the old revision is stale");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    stop(running).await;
}

#[tokio::test]
async fn an_orphan_can_still_be_edited_with_the_owner_it_shows() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    store_of(home.path())
        .set_automation_owner(
            &automation.id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            },
        )
        .unwrap();
    let shown = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect("automation.show");

    let edited = client
        .automation_update(&AutomationUpdateParams {
            name: Some("Renamed".to_owned()),
            expected_owner: Some(owner_of(&shown)),
            ..update_of(&automation.id)
        })
        .await
        .expect("an orphan can be edited");
    assert_eq!(edited.name, "Renamed");
    let ownership = edited.owner.expect("an owner");
    assert_eq!(ownership.state, AutomationOwnerState::Orphan);
    assert_eq!(ownership.owner, owner_of(&shown));
    stop(running).await;
}

#[tokio::test]
async fn enable_disable_or_remove_echoing_another_owner_is_refused_and_changes_nothing() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let seen = owner_of(&automation);
    let stale = AutomationOwner {
        revision: seen.revision + 1,
        ..seen.clone()
    };
    let removed_target = AutomationOwner {
        host: AutomationOwnerHost::Ssh {
            target: "build-box".to_owned(),
            generation: Some(1),
        },
        ..seen.clone()
    };

    let refused = client
        .automation_disable_expecting(&fenced(&automation.id, Some(stale.clone())))
        .await
        .expect_err("a disable with another owner is refused");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    let refused = client
        .automation_disable_expecting(&fenced(&automation.id, Some(removed_target.clone())))
        .await
        .expect_err("an unregistered target is refused");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_SSH_TARGET_REMOVED);
    assert!(
        shown(&client, &automation.id).await.enabled,
        "still enabled"
    );

    let disabled = client
        .automation_disable_expecting(&fenced(&automation.id, Some(seen.clone())))
        .await
        .expect("the owner it saw is accepted");
    assert!(!disabled.enabled);
    let refused = client
        .automation_enable_expecting(&fenced(&automation.id, Some(stale.clone())))
        .await
        .expect_err("an enable with another owner is refused");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    let after = shown(&client, &automation.id).await;
    assert!(!after.enabled, "still disabled");
    assert_eq!(after.next_run_at_ms, None);
    let enabled = client
        .automation_enable_expecting(&fenced(&automation.id, Some(seen.clone())))
        .await
        .expect("the owner it saw is accepted");
    assert!(enabled.enabled);

    for owner in [stale, removed_target] {
        let refused = client
            .automation_remove_expecting(&fenced(&automation.id, Some(owner)))
            .await
            .expect_err("a removal with another owner is refused");
        assert_ne!(remote_code(&refused), codes::AUTOMATION_NOT_FOUND);
    }
    assert_eq!(shown(&client, &automation.id).await.name, "Morning PRs");
    let removed = client
        .automation_remove_expecting(&fenced(&automation.id, Some(seen.clone())))
        .await
        .expect("the owner it saw is accepted");
    assert_eq!(removed.id, automation.id);
    let gone = client
        .automation_show(&super::automations::reference(&automation.id))
        .await
        .expect_err("removed");
    assert_eq!(remote_code(&gone), codes::AUTOMATION_NOT_FOUND);
    stop(running).await;
}

#[tokio::test]
async fn an_orphan_is_never_enabled_but_can_be_disabled_and_removed() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let before = owner_of(&automation);
    store_of(home.path())
        .set_automation_owner(
            &automation.id,
            &OwnerHost::Ssh {
                target: "build-box".to_owned(),
                generation: None,
            },
        )
        .unwrap();
    let orphan = owner_of(&shown(&client, &automation.id).await);

    // Enabling an orphan is refused with its code, by an older client and with the owner it shows.
    for params in [
        fenced(&automation.id, None),
        fenced(&automation.id, Some(orphan.clone())),
    ] {
        let refused = client
            .automation_enable_expecting(&params)
            .await
            .expect_err("an orphan is never enabled");
        assert_eq!(remote_code(&refused), codes::AUTOMATION_SSH_TARGET_REMOVED);
    }
    let refused = client
        .automation_disable_expecting(&fenced(&automation.id, Some(before)))
        .await
        .expect_err("a stale owner is refused even for an orphan");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_OWNER_CHANGED);
    assert!(shown(&client, &automation.id).await.enabled);

    let disabled = client
        .automation_disable(&super::automations::reference(&automation.id))
        .await
        .expect("an orphan can be disabled");
    assert!(!disabled.enabled);
    let refused = client
        .automation_enable(&super::automations::reference(&automation.id))
        .await
        .expect_err("an orphan is never enabled");
    assert_eq!(remote_code(&refused), codes::AUTOMATION_SSH_TARGET_REMOVED);
    let after = shown(&client, &automation.id).await;
    assert!(!after.enabled, "the refused enable wrote nothing");
    assert_eq!(after.next_run_at_ms, None);

    let removed = client
        .automation_remove_expecting(&fenced(&automation.id, Some(orphan)))
        .await
        .expect("an orphan can be removed");
    assert_eq!(removed.id, automation.id);
    assert_eq!(client.automation_list().await.unwrap().orphan_count, 0);
    stop(running).await;
}

#[tokio::test]
async fn an_older_client_still_enables_disables_and_removes_an_owned_automation() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;
    let automation = created(&client, home.path()).await;
    let reference = super::automations::reference(&automation.id);

    let disabled = client
        .automation_disable(&reference)
        .await
        .expect("disable");
    assert!(!disabled.enabled);
    assert_eq!(disabled.next_run_at_ms, None);
    let enabled = client.automation_enable(&reference).await.expect("enable");
    assert!(enabled.enabled);
    assert!(enabled.next_run_at_ms.is_some());
    assert_eq!(
        owner_of(&enabled),
        owner_of(&automation),
        "the owner is kept"
    );
    let removed = client.automation_remove(&reference).await.expect("remove");
    assert_eq!(removed.id, automation.id);
    assert!(
        client
            .automation_list()
            .await
            .unwrap()
            .automations
            .is_empty()
    );
    stop(running).await;
}
