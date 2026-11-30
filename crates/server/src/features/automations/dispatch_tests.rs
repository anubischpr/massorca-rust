//! The owner checked again at dispatch (AUTO-08): a recorded run whose owner changed or became an orphan starts and
//! prompts nothing, is failed with its code, and keeps the workspace placed for it.

use std::cell::{Cell, RefCell};
use std::path::Path;

use massorca_core_git::Git;
use massorca_core_store::{
    AutomationRow, AutomationRunRow, OwnerHost, ProjectKind, ProjectRow, Store, destination,
    new_id, now_ms, run_state,
};
use massorca_core_workspace::Workspaces;
use massorca_protocol::ErrorBody;
use massorca_protocol::codes;
use massorca_protocol::methods::agents::AgentStartParams;

use super::super::launch_options::Previous;
use super::super::run_calls::record;
use super::super::timer::tick;
use super::{RunAgents, dispatch_with};

/// 2026-11-25 09:00 UTC, an occurrence of a daily 09:00 automation in UTC.
const DUE: i64 = 1_795_597_200_000;

/// An agent service that answers `previous` with `previous`, after running `on_previous`, and counts what it is asked.
struct StandIn<'a> {
    previous: Previous,
    on_previous: RefCell<Box<dyn FnMut() + 'a>>,
    prompts: Cell<usize>,
    starts: Cell<usize>,
}

impl<'a> StandIn<'a> {
    fn new(previous: Previous, on_previous: impl FnMut() + 'a) -> Self {
        Self {
            previous,
            on_previous: RefCell::new(Box::new(on_previous)),
            prompts: Cell::new(0),
            starts: Cell::new(0),
        }
    }
}

impl RunAgents for StandIn<'_> {
    fn previous(&self, _store: &Store, _automation: &AutomationRow) -> Result<Previous, ErrorBody> {
        (self.on_previous.borrow_mut())();
        Ok(self.previous.clone())
    }

    fn prompt(&self, _session: &str, _text: &str) -> Result<(), ErrorBody> {
        self.prompts.set(self.prompts.get() + 1);
        Ok(())
    }

    fn start(&self, _params: AgentStartParams) -> Result<String, ErrorBody> {
        self.starts.set(self.starts.get() + 1);
        Ok("session-new".to_owned())
    }
}

/// A store, workspaces over it, and one automation in a project at `dir`: a git repository with a worktree per run
/// when `git`, otherwise a folder run in place.
fn fixture(dir: &Path, git: bool) -> (Store, Workspaces, AutomationRow) {
    let store = Store::open_in_memory().expect("in-memory store opens");
    let project_dir = dir.join("app");
    std::fs::create_dir_all(&project_dir).unwrap();
    if git {
        Git::with_binary("git")
            .init_repository(&project_dir)
            .expect("git init");
    }
    let path = project_dir.to_str().expect("utf-8 path").to_owned();
    let project = ProjectRow {
        id: new_id(),
        kind: if git {
            ProjectKind::Git
        } else {
            ProjectKind::Folder
        },
        path: path.clone(),
        path_key: path,
        name: "app".to_owned(),
        workspaces_root: dir.join("app-workspaces").to_str().unwrap().to_owned(),
        added_at: 1,
        base_ref: None,
        icon: None,
    };
    store.insert_project(&project).unwrap();
    let row = AutomationRow {
        id: new_id(),
        project_id: Some(project.id),
        name: "Morning PRs".to_owned(),
        prompt: "Summarise the open pull requests".to_owned(),
        agent_kind: "claude".to_owned(),
        cadence: "daily".to_owned(),
        time: "09:00".to_owned(),
        zone: Some("UTC".to_owned()),
        enabled: true,
        next_run_at: Some(DUE),
        destination: if git {
            destination::PROJECT_WORKTREE_PER_RUN
        } else {
            destination::PROJECT_DEFAULT
        }
        .to_owned(),
        created_at: 1,
        updated_at: 1,
        ..AutomationRow::default()
    };
    store.insert_automation(&row).unwrap();
    let workspaces = Workspaces::new(store.clone(), Git::with_binary("git"), dir.join("roots"));
    (store, workspaces, row)
}

fn dispatching(store: &Store, row: &AutomationRow) -> AutomationRunRow {
    let mut run = AutomationRunRow {
        id: new_id(),
        automation_id: row.id.clone(),
        trigger: "manual".to_owned(),
        scheduled_for: now_ms(),
        occurrences: 1,
        state: run_state::DISPATCHING.to_owned(),
        created_at: now_ms(),
        ..AutomationRunRow::default()
    };
    store.insert_automation_run(&mut run, None).unwrap();
    run
}

fn revision(store: &Store, id: &str) -> i64 {
    store
        .automation_owner(id)
        .unwrap()
        .expect("an owner")
        .revision
}

/// Moves the owner away and back: the same host at a later revision.
fn move_owner(store: &Store, id: &str) {
    let ssh = OwnerHost::Ssh {
        target: "build-box".to_owned(),
        generation: None,
    };
    store.set_automation_owner(id, &ssh).unwrap();
    store
        .set_automation_owner(id, &OwnerHost::ThisHost)
        .unwrap();
}

fn stored(store: &Store, run: &AutomationRunRow) -> AutomationRunRow {
    store.get_automation_run(&run.id).unwrap().expect("the run")
}

#[test]
fn a_reused_session_is_not_prompted_once_the_owner_changed() {
    let dir = tempfile::tempdir().unwrap();
    let (store, workspaces, row) = fixture(dir.path(), false);
    let run = dispatching(&store, &row);
    let recorded = revision(&store, &row.id);
    let agents = StandIn::new(Previous::Live("session-old".to_owned()), || {
        move_owner(&store, &row.id)
    });

    let dispatched = dispatch_with(&store, &agents, &workspaces, &row, &run, recorded);

    assert_eq!(agents.prompts.get(), 0, "the prompt was not sent");
    assert_eq!(agents.starts.get(), 0);
    assert_eq!(dispatched.session, None);
    let failed = stored(&store, &run);
    assert_eq!(failed.state, run_state::DISPATCH_FAILED);
    assert_eq!(
        failed.reason_code.as_deref(),
        Some(codes::AUTOMATION_OWNER_CHANGED)
    );
    assert_eq!(failed.session_id, None, "no intent was recorded");
}

#[test]
fn a_worktree_made_for_a_run_that_then_fails_its_owner_check_is_kept_and_announced() {
    let dir = tempfile::tempdir().unwrap();
    let (store, workspaces, row) = fixture(dir.path(), true);
    let agents = StandIn::new(Previous::None, || move_owner(&store, &row.id));
    let mut failed_run = None;

    let changed = tick(
        &store,
        DUE + 30_000,
        &mut |_automation| None,
        &mut |automation, run, revision| {
            failed_run = Some(run.clone());
            dispatch_with(&store, &agents, &workspaces, automation, run, revision).made
        },
    )
    .unwrap();

    assert_eq!(agents.starts.get(), 0, "no agent started");
    let run = stored(&store, &failed_run.expect("the run was launched"));
    assert_eq!(run.state, run_state::DISPATCH_FAILED);
    assert_eq!(
        run.reason_code.as_deref(),
        Some(codes::AUTOMATION_OWNER_CHANGED)
    );
    let workspace = run
        .workspace_id
        .clone()
        .expect("the run names its worktree");
    assert!(
        store.get_workspace(&workspace).unwrap().is_some(),
        "the worktree is kept"
    );
    assert_eq!(changed.len(), 1);
    assert_eq!(
        changed[0].workspace.as_deref(),
        Some(workspace.as_str()),
        "the made worktree is announced"
    );
}

#[test]
fn a_run_now_whose_owner_changes_after_its_record_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, workspaces, row) = fixture(dir.path(), false);
    let (run, recorded) = record(&store, &row, None, |_row| None).unwrap();
    assert_eq!(run.state, run_state::DISPATCHING);
    let agents = StandIn::new(Previous::None, || move_owner(&store, &row.id));

    dispatch_with(&store, &agents, &workspaces, &row, &run, recorded);

    assert_eq!(agents.starts.get(), 0, "no agent started");
    let failed = stored(&store, &run);
    assert_eq!(failed.state, run_state::DISPATCH_FAILED);
    assert_eq!(
        failed.reason_code.as_deref(),
        Some(codes::AUTOMATION_OWNER_CHANGED)
    );
}

#[test]
fn an_orphan_at_dispatch_fails_with_the_code_its_reason_maps_to() {
    let dir = tempfile::tempdir().unwrap();
    let (store, workspaces, row) = fixture(dir.path(), false);
    let ssh = OwnerHost::Ssh {
        target: "build-box".to_owned(),
        generation: None,
    };
    store.set_automation_owner(&row.id, &ssh).unwrap();
    // Its revision is the one the run names, so only the orphan reason refuses it.
    let at = revision(&store, &row.id);
    let agents = StandIn::new(Previous::None, || {});

    let removed = dispatching(&store, &row);
    dispatch_with(&store, &agents, &workspaces, &row, &removed, at);
    assert_eq!(
        stored(&store, &removed).reason_code.as_deref(),
        Some(codes::AUTOMATION_SSH_TARGET_REMOVED)
    );

    store.register_ssh_target("build-box", now_ms()).unwrap();
    let at = revision(&store, &row.id);
    let spans = dispatching(&store, &row);
    dispatch_with(&store, &agents, &workspaces, &row, &spans, at);
    assert_eq!(
        stored(&store, &spans).reason_code.as_deref(),
        Some(codes::AUTOMATION_DESTINATION_INVALID)
    );
    assert_eq!(agents.starts.get(), 0);
}
