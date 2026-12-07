//! Bridge integration test for SKL-14 local skill deletion, trash listing, restore, and manual purge
//! against a real service on a fake home folder.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use massorca_desktop::service::{
    ConnectionState, ServiceBridge, ServiceHandle, SkillsListing, StoreState, StoreUpdate,
    connect_options,
};
use massorca_profile::Profile;
use massorca_protocol::methods::skill_delete::{SkillDeleteStatus, SkillsTrashPurgeParams};
use massorca_server::{DiscoveryOptions, RunningService, Service, ServiceConfig};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(30);

struct TempHome {
    _temp: tempfile::TempDir,
    path: PathBuf,
}

fn temp_home() -> TempHome {
    let temp = tempfile::tempdir().expect("temp dir");
    let path = temp.path().join("home");
    massorca_profile::create_home(&path).expect("private home");
    TempHome { _temp: temp, path }
}

fn profile(home: &Path) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), Some("default".to_owned()), |_| {
        None
    })
    .expect("profile resolves")
}

async fn until(
    updates: &mut UnboundedReceiver<StoreUpdate>,
    state: &mut StoreState,
    what: &str,
    done: impl Fn(&StoreState) -> bool,
) {
    let ok = timeout(WAIT, async {
        while !done(state) {
            let update = updates.recv().await.expect("bridge alive");
            state.apply(update, Instant::now());
        }
    })
    .await;
    assert!(ok.is_ok(), "timed out waiting for {what}");
}

#[tokio::test]
async fn the_bridge_previews_deletes_restores_and_purges_a_local_skill() {
    let profile_home = temp_home();
    let fake = tempfile::tempdir().expect("temp dir");
    let user_home = fake.path().join("user-home");
    let skill = user_home.join(".claude/skills/notes");
    fs::create_dir_all(&skill).expect("skill dir");
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: notes\ndescription: Notes.\n---\n",
    )
    .expect("skill file");

    let running: RunningService = Service::start_with_discovery(
        ServiceConfig {
            profile: profile(profile_home.path.as_path()),
            server_name: "massorca-test".to_owned(),
            server_version: "0.0.0-test".to_owned(),
        },
        DiscoveryOptions {
            home: Some(user_home),
            ..DiscoveryOptions::default()
        },
    )
    .await
    .expect("service starts");

    let mut bridge =
        ServiceBridge::start(profile(profile_home.path.as_path()), connect_options(None))
            .expect("bridge starts");
    let mut updates = bridge.take_updates().expect("updates");
    let handle: ServiceHandle = bridge.handle();
    let mut state = StoreState::default();

    until(&mut updates, &mut state, "connection", |s| {
        matches!(s.connection, ConnectionState::Connected { .. })
    })
    .await;
    handle.read_skills(1, false);
    until(&mut updates, &mut state, "skills", |s| {
        s.skills.get(&None).is_some_and(|r| r.request == 1)
    })
    .await;

    let skill_id = match &state.skills[&None].listing {
        SkillsListing::Found(found) => found
            .skills
            .iter()
            .find(|s| s.name == "notes")
            .expect("notes")
            .id
            .clone(),
        other => panic!("unexpected listing: {other:?}"),
    };

    let preview = handle
        .preview_skill_delete(None, vec![skill_id.clone()])
        .await
        .expect("preview");
    let guard = preview.guard_token.clone().expect("guard token");
    assert!(preview.entries[0].eligible && preview.entries[0].path.is_some());
    assert!(skill.join("SKILL.md").is_file(), "preview does not delete");

    let deleted = handle
        .delete_skills(None, vec![skill_id.clone()], guard)
        .await
        .expect("delete");
    assert_eq!(deleted.entries[0].status, SkillDeleteStatus::Deleted);
    let trash_id = deleted.entries[0].trash_id.clone().expect("trash id");
    assert!(!skill.exists(), "skill moved to trash");

    let trashed = handle
        .list_skill_trash(None)
        .await
        .expect("trash list")
        .expect("supported");
    assert_eq!(trashed.len(), 1);
    assert_eq!(trashed[0].trash_id, trash_id);

    let restored = handle
        .restore_skill_trash(None, trash_id)
        .await
        .expect("restore");
    assert_eq!(restored.name, "notes");
    assert!(skill.join("SKILL.md").is_file(), "skill restored to disk");
    assert!(
        handle
            .list_skill_trash(None)
            .await
            .expect("trash list")
            .expect("supported")
            .is_empty()
    );

    let preview2 = handle
        .preview_skill_delete(None, vec![skill_id.clone()])
        .await
        .expect("preview 2");
    let deleted2 = handle
        .delete_skills(None, vec![skill_id], preview2.guard_token.expect("guard"))
        .await
        .expect("delete 2");
    let trash_id2 = deleted2.entries[0].trash_id.clone().expect("trash id 2");
    let purged = handle
        .purge_skill_trash(
            None,
            SkillsTrashPurgeParams {
                trash_ids: vec![trash_id2.clone()],
                all: false,
            },
        )
        .await
        .expect("purge");
    assert_eq!(purged.purged_ids, vec![trash_id2]);
    assert!(
        handle
            .list_skill_trash(None)
            .await
            .expect("trash list")
            .expect("supported")
            .is_empty()
    );

    drop(bridge);
    running.shutdown_handle().shutdown();
    timeout(WAIT, running.wait())
        .await
        .expect("stop")
        .expect("clean stop");
}
