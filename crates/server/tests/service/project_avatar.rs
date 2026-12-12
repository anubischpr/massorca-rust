//! A project without an icon of its own takes its GitHub owner's avatar, filled after `project.add` answers, and
//! `project.update` with `refresh_icon` detects the icon again (decision 0182). The avatar transport is a fake, so no test
//! reaches the network.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use massorca_client::{Client, Subscription};
use massorca_protocol::methods::config::{self, ConfigSet};
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_PROJECT_CHANGED};
use massorca_protocol::methods::projects::{
    self, Project, ProjectAddParams, ProjectIcon, ProjectIconSource, ProjectKind, ProjectRef,
    ProjectUpdateParams,
};
use massorca_server::{AvatarReply, AvatarTransport};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

use super::common::{REPLY_WAIT, connect, start_with_avatar, stop, temp_home};

const GITHUB_ORIGIN: &str = "https://github.com/example-owner/widgets.git";
const AVATAR_URL: &str = "https://github.com/example-owner.png?size=64";
/// How long a test waits before it asserts that nothing happened.
const QUIET: Duration = Duration::from_millis(300);

fn png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(b"filler");
    bytes
}

fn png_reply() -> Result<AvatarReply, String> {
    Ok(AvatarReply {
        status: 200,
        location: None,
        body: png(),
    })
}

fn avatar_icon() -> ProjectIcon {
    ProjectIcon::avatar_from_bytes(&png(), Some("github.com/example-owner".to_owned()))
        .expect("a PNG")
}

/// Answers each avatar request with the answer it holds, and keeps the URLs it was asked for.
#[derive(Debug)]
struct FakeAvatars {
    answer: Mutex<Result<AvatarReply, String>>,
    asked: Mutex<Vec<String>>,
}

impl FakeAvatars {
    fn serving_png() -> Arc<Self> {
        Self::answering(png_reply())
    }

    fn failing() -> Arc<Self> {
        Self::answering(Err("timed out".to_owned()))
    }

    fn answering(answer: Result<AvatarReply, String>) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer),
            asked: Mutex::new(Vec::new()),
        })
    }

    /// Sets the answer that the requests after this call get.
    fn answer_with(&self, answer: Result<AvatarReply, String>) {
        *self.answer.lock().expect("lock") = answer;
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().expect("lock").clone()
    }

    /// Waits until `count` requests have been made; the background fill of an add makes its request after the add answers.
    async fn wait_for_requests(&self, count: usize) {
        timeout(REPLY_WAIT, async {
            while self.asked().len() < count {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the avatar was asked for");
    }
}

impl AvatarTransport for FakeAvatars {
    fn get(&self, url: &str, _timeout: Duration, _limit: usize) -> Result<AvatarReply, String> {
        self.asked.lock().expect("lock").push(url.to_owned());
        self.answer.lock().expect("lock").clone()
    }
}

/// A git repository with one commit at `dir`, and `origin` set to `origin` when one is given.
fn git_repo(dir: &Path, origin: Option<&str>) {
    std::fs::create_dir_all(dir).expect("create repository dir");
    run_git(dir, &["init", "-q"]);
    std::fs::write(dir.join("README.md"), "hello\n").expect("write readme");
    run_git(dir, &["add", "README.md"]);
    run_git(dir, &["commit", "-q", "-m", "initial"]);
    if let Some(url) = origin {
        run_git(dir, &["remote", "add", "origin", url]);
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = massorca_process::command("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn add_params(path: &Path) -> ProjectAddParams {
    ProjectAddParams {
        icon: None,
        path: path.to_str().expect("utf-8 path").to_owned(),
        name: None,
        kind: None,
        workspaces_root: None,
    }
}

fn update(project: &str, refresh_icon: bool) -> ProjectUpdateParams {
    ProjectUpdateParams {
        project: project.to_owned(),
        name: None,
        icon: None,
        refresh_icon,
    }
}

async fn set_fetch_owner_avatar(client: &Client, enabled: bool) {
    client
        .call::<_, Value>(
            config::SET,
            &ConfigSet {
                owner: None,
                key: "projects.fetch_owner_avatar".to_owned(),
                value: json!(enabled),
            },
        )
        .await
        .expect("config.set");
}

/// The next change event on `topic`, skipping the events of other topics; the wait is bounded by `REPLY_WAIT`.
async fn next_change(events: &mut Subscription, topic: &str) -> ChangeEvent {
    timeout(REPLY_WAIT, async {
        loop {
            let event = events
                .next_as::<ChangeEvent>()
                .await
                .expect("the stream is open")
                .expect("the event decodes");
            if event.topic == topic {
                return event;
            }
        }
    })
    .await
    .expect("the event arrives")
}

async fn shown(client: &Client, project: &str) -> Project {
    client
        .call(
            projects::SHOW,
            &ProjectRef {
                project: project.to_owned(),
            },
        )
        .await
        .expect("project.show")
}

#[tokio::test]
async fn adding_a_github_repository_without_an_icon_fills_it_with_the_owner_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    let mut events = client.subscribe_events().await.expect("subscribe");

    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");

    assert_eq!(
        added.icon, None,
        "the add answers before the avatar arrives"
    );
    let changed = next_change(&mut events, TOPIC_PROJECT_CHANGED).await;
    assert_eq!(changed.id, added.id);
    assert_eq!(shown(&client, &added.id).await.icon, Some(avatar_icon()));
    assert_eq!(avatars.asked(), vec![AVATAR_URL.to_owned()]);
    stop(running).await;
}

#[tokio::test]
async fn a_repository_icon_file_wins_and_no_avatar_is_asked_for() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    std::fs::write(repo.join("favicon.png"), png()).expect("write the icon file");
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;

    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");

    match added.icon {
        Some(ProjectIcon::Image { source, .. }) => assert_eq!(source, ProjectIconSource::File),
        other => panic!("the repository's file is the icon: {other:?}"),
    }
    sleep(QUIET).await;
    assert!(avatars.asked().is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_remote_on_another_host_is_never_asked_for_an_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some("https://gitlab.com/example-owner/widgets.git"));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;

    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");

    sleep(QUIET).await;
    assert_eq!(shown(&client, &added.id).await.icon, None);
    assert!(avatars.asked().is_empty());
    stop(running).await;
}

#[tokio::test]
async fn the_setting_off_keeps_the_add_from_fetching_an_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    set_fetch_owner_avatar(&client, false).await;

    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");

    sleep(QUIET).await;
    assert_eq!(shown(&client, &added.id).await.icon, None);
    assert!(avatars.asked().is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_failed_avatar_fetch_leaves_the_project_without_an_icon_and_the_add_succeeds() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::failing();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;

    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add still succeeds");

    avatars.wait_for_requests(1).await;
    assert_eq!(shown(&client, &added.id).await.icon, None);
    assert_eq!(avatars.asked(), vec![AVATAR_URL.to_owned()]);
    stop(running).await;
}

#[tokio::test]
async fn a_user_set_icon_is_kept_and_asks_for_no_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    let emoji = ProjectIcon::Emoji {
        emoji: "🚀".to_owned(),
    };
    let mut params = add_params(&repo);
    params.icon = Some(emoji.clone());

    let added: Project = client
        .call(projects::ADD, &params)
        .await
        .expect("project.add");

    sleep(QUIET).await;
    assert_eq!(shown(&client, &added.id).await.icon, Some(emoji));
    assert!(avatars.asked().is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_refresh_detects_the_avatar_and_publishes_project_changed() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    // The add's fetch fails, so the project has no icon until the refresh asks again and gets the avatar.
    let avatars = FakeAvatars::failing();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");
    avatars.wait_for_requests(1).await;
    assert_eq!(shown(&client, &added.id).await.icon, None);
    avatars.answer_with(png_reply());
    let mut events = client.subscribe_events().await.expect("subscribe");

    let refreshed: Project = client
        .call(projects::UPDATE, &update(&added.id, true))
        .await
        .expect("project.update with refresh_icon");

    assert_eq!(refreshed.icon, Some(avatar_icon()));
    assert_eq!(
        avatars.asked(),
        vec![AVATAR_URL.to_owned(), AVATAR_URL.to_owned()]
    );
    let changed = next_change(&mut events, TOPIC_PROJECT_CHANGED).await;
    assert_eq!(changed.id, added.id);
    stop(running).await;
}

#[tokio::test]
async fn a_refresh_takes_a_repository_file_and_asks_for_no_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    set_fetch_owner_avatar(&client, false).await;
    let added: Project = client
        .call(projects::ADD, &add_params(&repo))
        .await
        .expect("project.add");
    std::fs::write(repo.join("favicon.png"), png()).expect("write the icon file");

    let refreshed: Project = client
        .call(projects::UPDATE, &update(&added.id, true))
        .await
        .expect("project.update with refresh_icon");

    match refreshed.icon {
        Some(ProjectIcon::Image { source, .. }) => assert_eq!(source, ProjectIconSource::File),
        other => panic!("the repository's file is the icon: {other:?}"),
    }
    assert!(avatars.asked().is_empty(), "the setting is off");
    stop(running).await;
}

#[tokio::test]
async fn a_refresh_leaves_a_user_set_icon_alone_and_reads_no_avatar() {
    let home = temp_home();
    let repo = home.path().join("repo");
    git_repo(&repo, Some(GITHUB_ORIGIN));
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    set_fetch_owner_avatar(&client, false).await;
    let emoji = ProjectIcon::Emoji {
        emoji: "🚀".to_owned(),
    };
    let mut params = add_params(&repo);
    params.icon = Some(emoji.clone());
    let added: Project = client
        .call(projects::ADD, &params)
        .await
        .expect("project.add");
    set_fetch_owner_avatar(&client, true).await;

    let refreshed: Project = client
        .call(projects::UPDATE, &update(&added.id, true))
        .await
        .expect("project.update with refresh_icon");

    assert_eq!(refreshed.icon, Some(emoji));
    assert!(avatars.asked().is_empty());
    stop(running).await;
}

#[tokio::test]
async fn a_folder_project_refresh_never_asks_for_an_avatar() {
    let home = temp_home();
    let folder = home.path().join("notes");
    std::fs::create_dir_all(&folder).expect("create folder");
    let avatars = FakeAvatars::serving_png();
    let running = start_with_avatar(home.path(), "default", avatars.clone()).await;
    let client = connect(home.path(), "default").await;
    let mut params = add_params(&folder);
    params.kind = Some(ProjectKind::Folder);
    let added: Project = client.call(projects::ADD, &params).await.expect("add");

    let refreshed: Project = client
        .call(projects::UPDATE, &update(&added.id, true))
        .await
        .expect("project.update with refresh_icon");

    assert_eq!(refreshed.icon, None);
    assert!(avatars.asked().is_empty());
    stop(running).await;
}
