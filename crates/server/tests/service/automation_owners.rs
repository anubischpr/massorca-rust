//! Automation owners over the wire (AUTO-08): each automation shows its owner, the list counts its orphans with their
//! reasons, a run or an edit that echoes another owner is refused with a typed conflict, an orphan never runs, and a
//! re-registered SSH target adopts its automations again. SSH targets are seeded in the store: registering one from a
//! client belongs to AUTO-09.

use std::path::Path;

use massorca_client::Client;
use massorca_core_store::{OwnerHost, Store, now_ms};
use massorca_protocol::codes;
use massorca_protocol::methods::automations::{
    Automation, AutomationOwner, AutomationOwnerHost, AutomationOwnerState, AutomationRunNowParams,
    AutomationRunsParams, AutomationUpdateParams,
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
