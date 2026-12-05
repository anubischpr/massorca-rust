//! Crash safety of skill placement (decision 0150): a write stopped at a named change and recovered afterwards, the store
//! lock between two writers, and a real child process killed mid-write. Every folder is a temporary one.

use std::cell::RefCell;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

use massorca_process::command;

use super::bundled::{
    BundledState, bundled_staging, bundled_status, bundled_statuses, find_bundled, refresh_bundled,
    set_command_reference,
};
use super::placement::{
    managed_placements, place_skill_in, place_skill_with, place_skill_with_in, recover_placements,
    unplace_skill_in,
};
use super::placement_agents::PlacementAgent;
use super::placement_error::PlacementError;
use super::placement_journal::{CHECKPOINT, journal_path};
use super::placement_lock;
use super::placement_model::{
    LinkMode, Outcome, PlacementReport, PlacementScope, PlacementStore, Topology,
};
use super::placement_tree::tree_digest;

/// The command reference the tests render the bundled skill with; the child process sets the same one.
const REFERENCE: &str = "- `massorca test` (a fixture reference)";
/// The folder the child process works in: its profile, home and skill source.
const KILL_DIR: &str = "MASSORCA_SKILL_KILL_DIR";
/// The operation the child process runs, `place` or `unplace`.
const KILL_OP: &str = "MASSORCA_SKILL_KILL_OP";
/// The change at which the child process stops and waits to be killed.
const KILL_STOP: &str = "MASSORCA_SKILL_KILL_STOP";
/// The file the child process writes once it has stopped.
const KILL_READY: &str = "MASSORCA_SKILL_KILL_READY";
const SKILL: &str = "release-notes";

/// A home folder, a profile with its placement store, and a skill source, all in one temporary folder.
struct Fixture {
    temp: tempfile::TempDir,
    home: PathBuf,
    store: PlacementStore,
    source: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let temp = tempfile::TempDir::new().expect("a temporary folder");
        let home = temp.path().join("home");
        fs::create_dir_all(&home).expect("the home folder");
        let skills = temp.path().join("profile").join("skills");
        fs::create_dir_all(&skills).expect("the profile's skills folder");
        let store = PlacementStore::new(skills.join("placements.json"));
        let source = temp.path().join("source").join(name);
        write_skill(&source, "first");
        Self {
            temp,
            home,
            store,
            source,
        }
    }

    fn place(&self, agents: &[PlacementAgent]) -> Result<PlacementReport, PlacementError> {
        place_skill_in(
            &self.home,
            &PlacementScope::Global,
            &self.store,
            &self.source,
            agents,
        )
    }

    fn unplace(&self, agents: &[PlacementAgent]) -> Result<PlacementReport, PlacementError> {
        unplace_skill_in(
            &self.home,
            &PlacementScope::Global,
            &self.store,
            SKILL,
            agents,
        )
    }

    fn canonical(&self) -> PathBuf {
        self.home.join(".agents").join("skills").join(SKILL)
    }

    fn agent_folder(&self, agent: PlacementAgent) -> PathBuf {
        agent_folder_of(&self.home, agent, SKILL)
    }

    /// Whether any path MassOrca would make for the skill is left under the home folder.
    fn leftovers(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let canonical_root = self.home.join(".agents").join("skills");
        if let Ok(entries) = fs::read_dir(&canonical_root) {
            found.extend(entries.flatten().map(|entry| entry.path()));
        }
        for agent in [PlacementAgent::Claude, PlacementAgent::Cursor] {
            if self.agent_folder(agent).symlink_metadata().is_ok() {
                found.push(self.agent_folder(agent));
            }
        }
        found
    }
}

fn write_skill(folder: &Path, body: &str) {
    fs::create_dir_all(folder).expect("the skill folder");
    fs::write(folder.join("SKILL.md"), body).expect("the skill file");
}

/// The folder `agent` reads the skill `name` from under `home`.
fn agent_folder_of(home: &Path, agent: PlacementAgent, name: &str) -> PathBuf {
    agent
        .home_folder()
        .expect("an agent with its own folder")
        .iter()
        .fold(home.to_path_buf(), |dir, part| dir.join(part))
        .join(name)
}

/// Runs `write` until it reaches the change `stop`, where it unwinds as a crash would: no cleanup runs and the locks are
/// released. Returns each change reached, with whether the journal existed at that point.
fn crash_at(store: &PlacementStore, stop: &str, write: impl FnOnce()) -> Vec<(String, bool)> {
    let reached = Rc::new(RefCell::new(Vec::new()));
    let log = Rc::clone(&reached);
    let journal = journal_path(store);
    let stop = stop.to_owned();
    CHECKPOINT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |label: &str| {
            log.borrow_mut().push((label.to_owned(), journal.exists()));
            if label == stop {
                panic!("the write stopped at {label}");
            }
        }));
    });
    let outcome = catch_unwind(AssertUnwindSafe(write));
    CHECKPOINT.with(|hook| *hook.borrow_mut() = None);
    assert!(outcome.is_err(), "the write never reached its stop");
    reached.borrow().clone()
}

#[test]
fn the_journal_is_written_before_the_first_change() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];

    let reached = crash_at(&fixture.store, "agent:cursor", || {
        let _ = fixture.place(&agents);
    });

    let labels: Vec<&str> = reached.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels.first(), Some(&"begin"), "{labels:?}");
    assert!(
        reached.iter().all(|(_, journaled)| *journaled),
        "the journal is there at every change: {reached:?}"
    );
    assert!(labels.contains(&"canonical"), "{labels:?}");
}

#[test]
fn an_interrupted_place_is_undone_by_recovery() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "agent:cursor", || {
        let _ = fixture.place(&agents);
    });
    assert!(fixture.canonical().exists(), "the canonical copy was made");
    assert!(
        fixture.agent_folder(PlacementAgent::Claude).exists(),
        "the first agent's folder was made"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
}

#[test]
fn an_interrupted_place_after_its_commit_is_finished_by_recovery() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "record", || {
        let _ = fixture.place(&agents);
    });

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    let placed = managed_placements(&fixture.home, &fixture.store).expect("read");
    assert_eq!(placed.len(), 1, "{placed:?}");
    assert_eq!(placed[0].agents.len(), 2, "{placed:?}");
    assert!(fixture.agent_folder(PlacementAgent::Claude).exists());
    assert!(fixture.agent_folder(PlacementAgent::Cursor).exists());
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
}

#[test]
fn a_folder_the_user_made_survives_the_undo_of_a_place() {
    let fixture = Fixture::new(SKILL);
    let mine = fixture.agent_folder(PlacementAgent::Cursor);
    write_skill(&mine, "mine");
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "commit", || {
        let _ = fixture.place(&agents);
    });

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert_eq!(
        fs::read_to_string(mine.join("SKILL.md")).expect("the user's file"),
        "mine"
    );
    assert!(
        !fixture.canonical().exists(),
        "the write's own copy is undone"
    );
    assert!(!fixture.agent_folder(PlacementAgent::Claude).exists());
}

#[test]
fn an_interrupted_removal_is_finished_by_recovery() {
    let fixture = Fixture::new(SKILL);
    fixture
        .place(&[PlacementAgent::Claude, PlacementAgent::Cursor])
        .expect("placed");
    crash_at(&fixture.store, "remove:cursor", || {
        let _ = fixture.unplace(&[]);
    });

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
}

#[test]
fn a_removal_stopped_at_its_record_is_finished_by_recovery() {
    let fixture = Fixture::new(SKILL);
    fixture
        .place(&[PlacementAgent::Claude, PlacementAgent::Cursor])
        .expect("placed");
    crash_at(&fixture.store, "record", || {
        let _ = fixture.unplace(&[]);
    });

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

/// A profile where an older build placed the bundled skill for Claude and Cursor, so its copies are outdated.
struct Outdated {
    fixture: Fixture,
    staging: PathBuf,
    skill: &'static super::bundled::BundledSkill,
}

fn outdated_bundled() -> Outdated {
    set_command_reference(REFERENCE);
    let fixture = Fixture::new("massorca");
    fixture
        .place(&[PlacementAgent::Claude, PlacementAgent::Cursor])
        .expect("the older build placed it");
    let staging = bundled_staging(&fixture.store);
    let skill = find_bundled("massorca").expect("the bundled skill");
    Outdated {
        fixture,
        staging,
        skill,
    }
}

fn refresh(outdated: &Outdated) -> Result<PlacementReport, PlacementError> {
    refresh_bundled(
        &outdated.fixture.home,
        &outdated.fixture.store,
        &outdated.staging,
        outdated.skill,
    )
}

fn assert_refreshed(outdated: &Outdated) {
    let status = bundled_status(
        &outdated.fixture.home,
        &outdated.fixture.store,
        outdated.skill,
    )
    .expect("read");
    assert_eq!(status.state, BundledState::Current, "{status:?}");
    assert_eq!(status.agents.len(), 2, "{status:?}");
    let text = outdated.skill.text();
    for agent in [PlacementAgent::Claude, PlacementAgent::Cursor] {
        let folder = agent_folder_of(&outdated.fixture.home, agent, "massorca");
        assert_eq!(
            fs::read_to_string(folder.join("SKILL.md")).expect("the placed text"),
            text
        );
    }
    assert!(!journal_path(&outdated.fixture.store).exists());
}

#[test]
fn an_interrupted_refresh_is_finished_when_it_stops_while_removing() {
    let outdated = outdated_bundled();
    crash_at(&outdated.fixture.store, "remove:claude", || {
        let _ = refresh(&outdated);
    });

    recover_placements(&outdated.fixture.home, &outdated.fixture.store).expect("recovered");

    assert_refreshed(&outdated);
}

#[test]
fn an_interrupted_refresh_is_finished_when_it_stops_while_placing() {
    let outdated = outdated_bundled();
    crash_at(&outdated.fixture.store, "agent:cursor", || {
        let _ = refresh(&outdated);
    });

    recover_placements(&outdated.fixture.home, &outdated.fixture.store).expect("recovered");

    assert_refreshed(&outdated);
}

#[test]
fn a_journal_from_a_newer_build_is_refused_and_kept() {
    let fixture = Fixture::new(SKILL);
    fs::write(
        journal_path(&fixture.store),
        br#"{"version": 9, "operation": "place", "name": "release-notes", "root": "", "digest": ""}"#,
    )
    .expect("the journal");

    assert!(recover_placements(&fixture.home, &fixture.store).is_err());
    assert!(journal_path(&fixture.store).exists(), "the journal is kept");
}

#[test]
fn a_placement_waits_for_the_lock_another_writer_holds() {
    let fixture = Fixture::new(SKILL);
    let held = placement_lock::lock(&fixture.store, true)
        .expect("the lock")
        .expect("the folder exists");
    let store = fixture.store.clone();
    let home = fixture.home.clone();
    let source = fixture.source.clone();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        started_tx.send(()).expect("the start signal");
        let placed = place_skill_in(
            &home,
            &PlacementScope::Global,
            &store,
            &source,
            &[PlacementAgent::Claude],
        );
        (Instant::now(), placed.is_ok())
    });

    started_rx.recv().expect("the worker started");
    thread::sleep(Duration::from_millis(300));
    assert!(!worker.is_finished(), "the placement waits for the lock");
    let released = Instant::now();
    drop(held);

    let (finished, placed) = worker.join().expect("the worker");
    assert!(placed, "the placement runs once the lock is free");
    assert!(
        finished >= released,
        "the placement finished only after the lock was released"
    );
}

/// The child a kill test starts. It places or removes the skill in the folder the parent made, stops at the change the parent
/// named, writes the ready file and waits to be killed. It does nothing unless the parent set its environment.
#[test]
fn kill_child() {
    let Some(dir) = std::env::var_os(KILL_DIR) else {
        return;
    };
    let dir = PathBuf::from(dir);
    let stop = std::env::var(KILL_STOP).expect("the stop");
    let ready = PathBuf::from(std::env::var_os(KILL_READY).expect("the ready file"));
    let store = PlacementStore::new(dir.join("profile").join("skills").join("placements.json"));
    let home = dir.join("home");
    let source = dir.join("source").join(SKILL);
    let removing = std::env::var(KILL_OP).expect("the operation") == "unplace";
    CHECKPOINT.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move |label: &str| {
            if label == stop {
                fs::write(&ready, b"stopped").expect("the ready file");
                loop {
                    thread::sleep(Duration::from_secs(3600));
                }
            }
        }));
    });
    if removing {
        let _ = unplace_skill_in(&home, &PlacementScope::Global, &store, SKILL, &[]);
    } else {
        let _ = place_skill_in(
            &home,
            &PlacementScope::Global,
            &store,
            &source,
            &[PlacementAgent::Claude, PlacementAgent::Cursor],
        );
    }
    panic!("the child was not stopped");
}

/// Starts the test program as a child that runs `kill_child` for the folder `dir`, stopped at `stop`.
fn spawn_child(dir: &Path, operation: &str, stop: &str, ready: &Path) -> Child {
    let program = std::env::current_exe().expect("the test program");
    command(program)
        .args([
            "--exact",
            "skills::placement_crash_tests::kill_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(KILL_DIR, dir)
        .env(KILL_OP, operation)
        .env(KILL_STOP, stop)
        .env(KILL_READY, ready)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child")
}

/// Waits until the child writes its ready file. Returns false when it never does.
fn wait_until_stopped(ready: &Path) -> bool {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !ready.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Kills the child by its own process id, so no other process is ever touched.
fn kill(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn a_place_killed_mid_copy_leaves_nothing_behind_after_recovery() {
    let fixture = Fixture::new(SKILL);
    let ready = fixture.temp.path().join("ready");
    let child = spawn_child(fixture.temp.path(), "place", "copy", &ready);
    let stopped = wait_until_stopped(&ready);
    kill(child);
    assert!(stopped, "the child stopped mid-copy");

    let staging_left = fs::read_dir(fixture.home.join(".agents").join("skills"))
        .expect("the canonical root")
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with(".release-notes.placing-")
        });
    assert!(staging_left, "the killed copy left its staging folder");

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
}

#[test]
fn an_unplace_killed_between_two_agents_is_finished_after_recovery() {
    let fixture = Fixture::new(SKILL);
    fixture
        .place(&[PlacementAgent::Claude, PlacementAgent::Cursor])
        .expect("placed");
    let ready = fixture.temp.path().join("ready");
    let child = spawn_child(fixture.temp.path(), "unplace", "remove:cursor", &ready);
    let stopped = wait_until_stopped(&ready);
    kill(child);
    assert!(stopped, "the child stopped between the two agents");
    assert!(
        !fixture.agent_folder(PlacementAgent::Claude).exists(),
        "the first agent's folder was removed before the kill"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}

#[test]
fn a_crash_after_the_canonical_copy_moves_into_place_is_undone_by_recovery() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "moved:canonical", || {
        let _ = place_skill_with(
            &fixture.home,
            &fixture.store,
            &fixture.source,
            &agents,
            LinkMode::Unavailable,
        );
    });
    assert!(
        fixture.canonical().exists(),
        "the canonical copy was moved into place"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
    fixture
        .place(&agents)
        .expect("the next placement is not blocked");
}

#[test]
fn a_crash_after_an_agent_link_moves_into_place_is_undone_by_recovery() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "moved:claude", || {
        let _ = fixture.place(&agents);
    });
    assert!(
        fixture
            .agent_folder(PlacementAgent::Claude)
            .symlink_metadata()
            .is_ok(),
        "the link was moved into place"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
    let report = fixture
        .place(&agents)
        .expect("the next placement is not blocked");
    let claude = report
        .agents
        .iter()
        .find(|row| row.agent == PlacementAgent::Claude)
        .expect("Claude's row");
    assert_eq!(claude.outcome, Outcome::Placed(Topology::Alias));
}

#[test]
fn a_crash_after_an_agent_copy_moves_into_place_is_undone_by_recovery() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "moved:claude", || {
        let _ = place_skill_with(
            &fixture.home,
            &fixture.store,
            &fixture.source,
            &agents,
            LinkMode::Unavailable,
        );
    });
    assert!(
        fixture.agent_folder(PlacementAgent::Claude).exists(),
        "the copy was moved into place"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
    let report = place_skill_with(
        &fixture.home,
        &fixture.store,
        &fixture.source,
        &agents,
        LinkMode::Unavailable,
    )
    .expect("the next placement is not blocked");
    let claude = report
        .agents
        .iter()
        .find(|row| row.agent == PlacementAgent::Claude)
        .expect("Claude's row");
    assert_eq!(claude.outcome, Outcome::Placed(Topology::Copy));
}

/// A write in the workspace `project-one` stopped mid-copy, leaving its journal for the store.
fn crashed_workspace_place(fixture: &Fixture) -> PathBuf {
    let workspace = fixture.temp.path().join("workspace");
    let scope = PlacementScope::Workspace("project-one".to_owned());
    crash_at(&fixture.store, "copy", || {
        let _ = place_skill_with_in(
            &workspace,
            &scope,
            &fixture.store,
            &fixture.source,
            &[PlacementAgent::Claude],
            LinkMode::Unavailable,
        );
    });
    workspace
}

#[test]
fn a_workspace_journal_does_not_block_global_reads_or_startup_recovery() {
    set_command_reference(REFERENCE);
    let fixture = Fixture::new(SKILL);
    crashed_workspace_place(&fixture);

    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("the global list reads")
            .is_empty()
    );
    bundled_statuses(&fixture.home, &fixture.store).expect("the bundled list reads");
    recover_placements(&fixture.home, &fixture.store).expect("startup recovery skips it");
    assert!(
        journal_path(&fixture.store).exists(),
        "the workspace's journal is kept for its own scope"
    );
}

#[test]
fn a_global_write_waits_for_a_workspace_journal_and_its_own_scope_recovers_it() {
    let fixture = Fixture::new(SKILL);
    let workspace = crashed_workspace_place(&fixture);
    let scope = PlacementScope::Workspace("project-one".to_owned());

    let refused = fixture.place(&[PlacementAgent::Cursor]);

    assert!(
        matches!(refused, Err(PlacementError::InvalidRecord(_))),
        "{refused:?}"
    );
    assert!(
        journal_path(&fixture.store).exists(),
        "the refused write left the journal alone"
    );

    place_skill_with_in(
        &workspace,
        &scope,
        &fixture.store,
        &fixture.source,
        &[PlacementAgent::Claude],
        LinkMode::Unavailable,
    )
    .expect("the workspace's own write recovers its journal");
    assert!(
        !journal_path(&fixture.store).exists(),
        "the journal is gone"
    );
    fixture
        .place(&[PlacementAgent::Cursor])
        .expect("the global write runs once the journal is gone");
}

/// Writes `journal` as the leftover journal of the store, as a crash or a tampered file would leave it.
fn write_journal(store: &PlacementStore, journal: serde_json::Value) {
    fs::write(journal_path(store), journal.to_string()).expect("the journal");
}

#[test]
fn a_journal_with_an_absolute_name_deletes_nothing_and_is_refused() {
    let fixture = Fixture::new(SKILL);
    let victim = fixture.temp.path().join("victim");
    write_skill(&victim, "precious");
    let name = victim.to_string_lossy().into_owned();
    let digest = tree_digest(&victim).expect("a digest");
    write_journal(
        &fixture.store,
        serde_json::json!({
            "version": 1,
            "operation": "place",
            "name": name,
            "root": fixture.home,
            "digest": digest,
            "placing": { "agents": [], "canonical_staging": format!(".{name}.placing-1-1") },
        }),
    );

    assert!(recover_placements(&fixture.home, &fixture.store).is_err());

    assert_eq!(
        fs::read_to_string(victim.join("SKILL.md")).expect("the folder survives"),
        "precious"
    );
    assert!(journal_path(&fixture.store).exists(), "the journal is kept");
}

#[test]
fn a_journal_with_a_parent_name_deletes_nothing_and_is_refused() {
    let fixture = Fixture::new(SKILL);
    let victim = fixture.home.join(".agents").join("victim");
    write_skill(&victim, "precious");
    let digest = tree_digest(&victim).expect("a digest");
    write_journal(
        &fixture.store,
        serde_json::json!({
            "version": 1,
            "operation": "place",
            "name": "../victim",
            "root": fixture.home,
            "digest": digest,
            "placing": { "agents": [], "canonical_staging": ".../victim.placing-1-1" },
        }),
    );

    assert!(recover_placements(&fixture.home, &fixture.store).is_err());

    assert_eq!(
        fs::read_to_string(victim.join("SKILL.md")).expect("the folder survives"),
        "precious"
    );
}

#[test]
fn a_journal_for_another_folder_is_refused_and_leaves_its_copy() {
    let fixture = Fixture::new(SKILL);
    let other = fixture.temp.path().join("other");
    let copy = other.join(".agents").join("skills").join(SKILL);
    write_skill(&copy, "first");
    let digest = tree_digest(&fixture.source).expect("a digest");
    write_journal(
        &fixture.store,
        serde_json::json!({
            "version": 1,
            "operation": "place",
            "name": SKILL,
            "root": other,
            "digest": digest,
            "placing": { "agents": [], "canonical_staging": format!(".{SKILL}.placing-1-1") },
        }),
    );

    assert!(recover_placements(&fixture.home, &fixture.store).is_err());

    assert_eq!(
        fs::read_to_string(copy.join("SKILL.md")).expect("the copy survives"),
        "first"
    );
    assert!(journal_path(&fixture.store).exists(), "the journal is kept");
}

#[test]
fn a_journal_with_a_relative_root_or_a_foreign_staging_name_is_refused() {
    let fixture = Fixture::new(SKILL);
    let digest = tree_digest(&fixture.source).expect("a digest");
    write_journal(
        &fixture.store,
        serde_json::json!({
            "version": 1,
            "operation": "place",
            "name": SKILL,
            "root": "relative/home",
            "digest": digest,
            "placing": {},
        }),
    );
    assert!(recover_placements(&fixture.home, &fixture.store).is_err());

    write_journal(
        &fixture.store,
        serde_json::json!({
            "version": 1,
            "operation": "place",
            "name": SKILL,
            "root": fixture.home,
            "digest": digest,
            "placing": { "agents": [], "canonical_staging": "../escape.placing-1-1" },
        }),
    );
    assert!(recover_placements(&fixture.home, &fixture.store).is_err());
}

#[test]
fn a_folder_that_appears_at_a_planned_path_after_the_crash_survives_the_undo() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "agent:cursor", || {
        let _ = fixture.place(&agents);
    });
    // The user copies the same skill into the folder the crashed write had planned for Cursor.
    let planned = fixture.agent_folder(PlacementAgent::Cursor);
    write_skill(&planned, "first");

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert_eq!(
        fs::read_to_string(planned.join("SKILL.md")).expect("the user's folder survives"),
        "first"
    );
    assert!(!fixture.agent_folder(PlacementAgent::Claude).exists());
    assert!(!fixture.canonical().exists());
}

#[test]
fn a_placed_copy_edited_before_recovery_survives() {
    let fixture = Fixture::new(SKILL);
    let agents = [PlacementAgent::Claude, PlacementAgent::Cursor];
    crash_at(&fixture.store, "agent:cursor", || {
        let _ = place_skill_with(
            &fixture.home,
            &fixture.store,
            &fixture.source,
            &agents,
            LinkMode::Unavailable,
        );
    });
    let copy = fixture.agent_folder(PlacementAgent::Claude);
    fs::write(copy.join("notes.md"), "mine").expect("the user's edit");

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert_eq!(
        fs::read_to_string(copy.join("notes.md")).expect("the edit survives"),
        "mine"
    );
    assert!(!fixture.canonical().exists());
}

#[test]
fn a_delete_interrupted_after_its_tombstone_rename_is_completed_by_recovery() {
    let fixture = Fixture::new(SKILL);
    fixture
        .place(&[PlacementAgent::Claude, PlacementAgent::Cursor])
        .expect("placed");
    crash_at(&fixture.store, "tombstone-delete", || {
        let _ = fixture.unplace(&[]);
    });
    let moved_aside = fs::read_dir(fixture.home.join(".agents").join("skills"))
        .expect("the canonical root")
        .flatten()
        .any(|entry| entry.file_name().to_string_lossy().contains(".removing-"));
    assert!(
        moved_aside,
        "the canonical copy was moved aside before the crash"
    );

    recover_placements(&fixture.home, &fixture.store).expect("recovered");

    assert!(
        managed_placements(&fixture.home, &fixture.store)
            .expect("read")
            .is_empty()
    );
    assert!(fixture.leftovers().is_empty(), "{:?}", fixture.leftovers());
}
