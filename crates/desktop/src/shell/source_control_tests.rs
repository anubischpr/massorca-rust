//! Element tests of the Source control panel on a scripted service: the watch that follows the selected
//! workspace, the stage call and its refusal, the discard flow and its waiver, the commit box's
//! refusal, and every state of the panel drawing. Each call is answered by hand; no window opens.

use gpui::{TestAppContext, VisualTestContext, px, size};
use massorca_protocol::codes;
use massorca_protocol::methods::agents::{
    Activity, ActivitySource, ActivityState, Execution, Outcome,
};
use massorca_protocol::methods::files::{FileEntry, FileKind, FileList, FileMatch, FileSearch};
use massorca_protocol::methods::git::ChangeKind;
use massorca_protocol::methods::git::commit::GitCommitParams;
use massorca_protocol::methods::git::diff::GitDiffFile;
use massorca_protocol::methods::git::index::GitDiscarded;
use massorca_protocol::methods::git::log::{Commit, GitLog, Signature};
use massorca_protocol::methods::git::status::{
    BranchState, ConflictKind, GitStatus, StatusEntry, StatusTotals,
};
use massorca_protocol::methods::terminals::{ExitReason, Terminal, TerminalExit, TerminalState};

use super::service_tests::{Rig, click, draw, rig};
use super::source_control::ProjectTab;
use crate::model::canvas::Canvas;
use crate::model::navigation::Mode;
use crate::model::regions::Region;
use crate::model::source_control_flow::{DiscardStage, DiscardTarget};
use crate::service::fixtures::{agent, project, workspace};
use crate::service::{Command, FileCommand, GitUpdate, Refusal, StoreUpdate};

/// Selects workspace `w1` and opens the Source control tab for it, then draws the window.
fn open_panel(rig: &Rig, cx: &mut VisualTestContext) {
    rig.shell
        .update(cx, |shell, _| shell.model.open_workspace("w1"));
    rig.shell
        .update(cx, |shell, cx| shell.open_source_control(cx));
    cx.run_until_parked();
    draw(cx);
}

fn entry(path: &str) -> StatusEntry {
    StatusEntry {
        path: path.to_owned(),
        ..crate::service::fixtures::base_status_entry()
    }
}

fn status(entries: Vec<StatusEntry>) -> GitStatus {
    GitStatus {
        branch: BranchState {
            head: Some("feat/scm".into()),
            oid: Some("a".repeat(40)),
            upstream: Some("origin/main".into()),
            ahead: Some(1),
            behind: Some(0),
            ..crate::service::fixtures::base_branch_state()
        },
        entries,
        totals: StatusTotals::default(),
        ..crate::service::fixtures::base_git_status()
    }
}

fn history() -> GitLog {
    let signature = Signature {
        ..crate::service::fixtures::base_signature()
    };
    GitLog {
        commits: vec![Commit {
            id: "0123456789abcdef0123456789abcdef01234567".into(),
            author: signature.clone(),
            committer: signature,
            message: "first\n".into(),
            ..crate::service::fixtures::base_commit()
        }],
        ..crate::service::fixtures::base_git_log()
    }
}

/// The first call the panel sent, which must be the one a test expects.
fn next(rig: &mut Rig) -> Command {
    rig.script.next().expect("the panel sent a call")
}

#[gpui::test]
fn the_panel_watches_the_selected_workspace_while_its_tab_is_open(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    assert!(matches!(
        next(&mut rig),
        Command::GitWatch { workspace } if workspace == "w1"
    ));

    // Closing the Project sidebar stops the watch: the panel is no longer on screen.
    rig.shell.update(cx, |shell, _| {
        shell.model.toggle_region(Region::ProjectSidebar)
    });
    draw(cx);
    assert!(matches!(
        next(&mut rig),
        Command::GitUnwatch { workspace } if workspace == "w1"
    ));
}

#[gpui::test]
fn staging_sends_one_call_and_a_refusal_shows_under_the_panel(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);

    rig.shell.update(cx, |shell, cx| {
        shell.set_staged(Some("README.md".into()), false, cx);
    });
    cx.run_until_parked();
    let Command::GitStage { params, reply } = next(&mut rig) else {
        panic!("a stage call was expected");
    };
    assert_eq!(params.paths, ["README.md"]);
    assert!(!params.all);
    let _ = reply.send(Err(Refusal::Failed {
        code: codes::GIT_INDEX_LOCKED.into(),
        message: "The index is locked.".into(),
    }));
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.source_control.error.as_deref(),
            Some("The index is locked.")
        );
        assert!(!shell.source_control.busy, "the answer frees the controls");
    });
}

#[gpui::test]
fn discard_asks_then_retries_with_only_the_waiver_its_refusal_names(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);

    let tracked = DiscardTarget {
        path: "README.md".into(),
        untracked: false,
    };
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![tracked], cx));
    draw(cx);
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { params, reply } = next(&mut rig) else {
        panic!("a discard call was expected");
    };
    assert!(!params.delete_untracked && !params.include_staged);
    let _ = reply.send(Err(Refusal::GitRefused {
        code: codes::GIT_DISCARD_STAGED.into(),
        message: "The file has staged changes.".into(),
        paths: vec!["README.md".into()],
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let stage = shell
            .source_control
            .discard
            .as_ref()
            .map(|flow| flow.stage().clone());
        assert_eq!(
            stage,
            Some(DiscardStage::Staged {
                paths: vec!["README.md".into()]
            })
        );
    });

    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { params, reply } = next(&mut rig) else {
        panic!("the waived discard was expected");
    };
    assert!(params.include_staged && !params.delete_untracked);
    let _ = reply.send(Ok(GitDiscarded::default()));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.source_control.discard.is_none(), "the dialog closes");
    });
}

#[gpui::test]
fn the_first_dialog_of_an_untracked_selection_says_delete_and_confirms_once(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);

    let untracked = DiscardTarget {
        path: "notes.md".into(),
        untracked: true,
    };
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![untracked], cx));
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let copy = shell
            .source_control
            .discard
            .as_ref()
            .map(|flow| flow.copy())
            .expect("the dialog is open");
        assert_eq!(copy.title, "Delete notes.md?");
        assert_eq!(copy.action, "Delete file");
    });

    // One confirmation sends the call that deletes the file: there is no second dialog.
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { params, reply } = next(&mut rig) else {
        panic!("the discard call was expected");
    };
    assert!(params.delete_untracked && !params.include_staged);
    assert_eq!(params.paths, ["notes.md"]);
    let _ = reply.send(Ok(GitDiscarded::default()));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.source_control.discard.is_none());
    });
}

#[gpui::test]
fn a_refused_commit_shows_its_reason_under_the_message_field(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);

    rig.shell.update(cx, |shell, cx| shell.submit_commit(cx));
    cx.run_until_parked();
    let Command::GitCommit { params, reply } = next(&mut rig) else {
        panic!("a commit call was expected");
    };
    let GitCommitParams { message, .. } = params;
    assert_eq!(
        message.as_deref(),
        Some(""),
        "the blank message goes to the service"
    );
    let _ = reply.send(Err(Refusal::Failed {
        code: codes::GIT_COMMIT_MESSAGE_EMPTY.into(),
        message: "The message is empty.".into(),
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.source_control.commit.message_error.as_deref(),
            Some("Write a commit message.")
        );
        assert!(!shell.source_control.commit.busy());
    });
}

#[gpui::test]
fn every_state_of_the_panel_draws(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);
    let send = |rig: &Rig, update: GitUpdate| {
        rig.updates
            .send(StoreUpdate::Git(update))
            .expect("the store listens");
    };

    // Loading: nothing answered yet. Then a folder that is not a repository.
    send(
        &rig,
        GitUpdate::Status {
            workspace: "w1".into(),
            result: Err(Refusal::Failed {
                code: codes::GIT_NOT_A_REPOSITORY.into(),
                message: "This folder is not a repository.".into(),
            }),
        },
    );
    cx.run_until_parked();
    draw(cx);

    // A status the service could not read.
    send(
        &rig,
        GitUpdate::Status {
            workspace: "w1".into(),
            result: Err(Refusal::Failed {
                code: codes::GIT_FAILED.into(),
                message: "git could not read the index".into(),
            }),
        },
    );
    cx.run_until_parked();
    draw(cx);

    // A repository with every kind of change, its history, and a watch that is degraded.
    let mut staged = entry("src/main.rs");
    staged.staged = Some(ChangeKind::Modified);
    let mut changed = entry("README.md");
    changed.unstaged = Some(ChangeKind::Modified);
    let mut untracked = entry("notes.md");
    untracked.untracked = true;
    let mut conflicted = entry("Cargo.lock");
    conflicted.conflict = Some(massorca_protocol::methods::git::status::ConflictKind::BothModified);
    send(
        &rig,
        GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![staged, changed, untracked, conflicted])),
        },
    );
    send(
        &rig,
        GitUpdate::Log {
            workspace: "w1".into(),
            result: Ok(history()),
        },
    );
    send(
        &rig,
        GitUpdate::Watch {
            workspace: "w1".into(),
            degraded: Some("The file system cannot be watched.".into()),
        },
    );
    cx.run_until_parked();
    draw(cx);

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.source_control.watching.as_deref(), Some("w1"));
    });
}

#[gpui::test]
fn the_commit_draft_does_not_follow_the_selection_to_another_workspace(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![
                workspace("w1", "p1", "fix-login", 1),
                workspace("w2", "p1", "other", 2),
            ],
        })
        .expect("the store listens");
    cx.run_until_parked();
    open_panel(&rig, cx);

    // A message typed for w1 is in the box.
    rig.shell.update_in(cx, |shell, window, cx| {
        let field = shell.source_control.commit_field.clone();
        field.update(cx, |field, cx| field.set_text("half-written", window, cx));
    });
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        assert_eq!(
            shell.source_control.commit_field.read(cx).text(),
            "half-written"
        );
    });

    // Selecting w2 empties the box and the commit form; coming back to w1 does not restore the draft.
    rig.shell
        .update(cx, |shell, _| shell.model.open_workspace("w2"));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.source_control.commit_field.read(cx).text(), "");
        assert_eq!(shell.source_control.commit.message, "");
    });
    rig.shell
        .update(cx, |shell, _| shell.model.open_workspace("w1"));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.source_control.commit_field.read(cx).text(), "");
        assert_eq!(shell.source_control.commit.message, "");
    });
}

#[gpui::test]
fn a_late_discard_answer_does_not_reshape_the_dialog_of_another_workspace(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![
                workspace("w1", "p1", "fix-login", 1),
                workspace("w2", "p1", "other", 2),
            ],
        })
        .expect("the store listens");
    cx.run_until_parked();
    open_panel(&rig, cx);
    next(&mut rig);

    // A discard of a.txt in w1 is confirmed, and its call is out.
    let a = DiscardTarget {
        path: "a.txt".into(),
        untracked: false,
    };
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![a], cx));
    draw(cx);
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { reply: a_reply, .. } = next(&mut rig) else {
        panic!("a discard call for a.txt was expected");
    };

    // The selection moves to w2 while that call is pending, and b.txt is opened for discard there.
    rig.shell
        .update(cx, |shell, _| shell.model.open_workspace("w2"));
    draw(cx);
    while rig.script.next().is_some() {}
    let b = DiscardTarget {
        path: "b.txt".into(),
        untracked: false,
    };
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![b], cx));
    draw(cx);

    // a.txt's answer arrives late: the service refused it because of its staged changes.
    let _ = a_reply.send(Err(Refusal::GitRefused {
        code: codes::GIT_DISCARD_STAGED.into(),
        message: "a.txt has staged changes.".into(),
        paths: vec!["a.txt".into()],
    }));
    cx.run_until_parked();
    draw(cx);

    // b.txt's dialog is still its first dialog, and confirming it sends b.txt alone.
    rig.shell.read_with(cx, |shell, _| {
        let flow = shell
            .source_control
            .discard
            .as_ref()
            .expect("b.txt's dialog is open");
        assert_eq!(flow.stage(), &DiscardStage::Confirm);
        assert_eq!(flow.copy().title, "Discard changes in b.txt?");
    });
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { params, .. } = next(&mut rig) else {
        panic!("a discard call for b.txt was expected");
    };
    assert_eq!(params.paths, ["b.txt"]);
    assert!(!params.include_staged, "b.txt's staged changes stay");
}

#[gpui::test]
fn a_late_answer_does_not_reach_a_reopened_discard_of_the_same_file(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_panel(&rig, cx);
    next(&mut rig);

    // A discard of a.txt is confirmed, and its call is out.
    let a = DiscardTarget {
        path: "a.txt".into(),
        untracked: false,
    };
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![a.clone()], cx));
    draw(cx);
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard {
        reply: first_reply, ..
    } = next(&mut rig)
    else {
        panic!("a discard call for a.txt was expected");
    };

    // The dialog is cancelled while that call is out, and a.txt is opened for discard again in the same workspace.
    rig.shell.update(cx, |shell, cx| shell.close_discard(cx));
    rig.shell
        .update(cx, |shell, cx| shell.open_discard(vec![a], cx));
    draw(cx);
    let reopened = rig.shell.read_with(cx, |shell, _| {
        shell
            .source_control
            .discard
            .as_ref()
            .map(|flow| (flow.id(), flow.stage().clone(), flow.copy()))
    });
    assert!(reopened.is_some(), "the reopened dialog is open");

    // The first call's answer arrives late: it asked for the staged waiver.
    let _ = first_reply.send(Err(Refusal::GitRefused {
        code: codes::GIT_DISCARD_STAGED.into(),
        message: "a.txt has staged changes.".into(),
        paths: vec!["a.txt".into()],
    }));
    cx.run_until_parked();
    draw(cx);

    // The reopened dialog is unchanged: same id, same stage, same words, and nothing in flight.
    rig.shell.read_with(cx, |shell, _| {
        let flow = shell
            .source_control
            .discard
            .as_ref()
            .expect("the reopened dialog is still open");
        assert_eq!(
            (flow.id(), flow.stage().clone(), flow.copy()),
            reopened.clone().expect("the reopened dialog was open"),
        );
        assert_eq!(flow.stage(), &DiscardStage::Confirm);
        assert!(!flow.busy(), "the late answer sent nothing");
    });

    // Confirming it sends a.txt alone, with no staged waiver.
    rig.shell.update(cx, |shell, cx| shell.confirm_discard(cx));
    cx.run_until_parked();
    let Command::GitDiscard { params, .. } = next(&mut rig) else {
        panic!("a discard call for a.txt was expected");
    };
    assert_eq!(params.paths, ["a.txt"]);
    assert!(!params.include_staged && !params.delete_untracked);
}

#[gpui::test]
fn clicking_every_project_sidebar_tab_switches_tab_both_inline_and_in_overlay(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1440.), px(900.)));
    rig.shell.update(cx, |shell, cx| {
        shell.model.open_workspace("w1");
        shell.model.toggle_region(Region::ProjectSidebar);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("region-column-Project sidebar").is_some(),
        "Project sidebar renders inline at wide width"
    );

    for (selector, expected) in [
        ("tab-1", ProjectTab::Sessions),
        ("tab-2", ProjectTab::SourceControl),
        ("tab-3", ProjectTab::Checks),
        ("tab-0", ProjectTab::Files),
    ] {
        click(cx, selector);
        draw(cx);
        assert_eq!(
            rig.shell.read_with(cx, |shell, _| shell.source_control.tab),
            expected,
            "inline click on {selector} selects {expected:?}"
        );
    }

    // Resize narrow so Project sidebar collapses to an overlay, then re-open it as an overlay.
    cx.simulate_resize(size(px(1000.), px(900.)));
    rig.shell.update(cx, |shell, cx| {
        if !shell.model.region_visible(Region::ProjectSidebar) {
            shell.model.toggle_region(Region::ProjectSidebar);
        }
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("region-overlay-Project sidebar").is_some(),
        "Project sidebar renders as an overlay at narrow width"
    );

    for (selector, expected) in [
        ("tab-1", ProjectTab::Sessions),
        ("tab-2", ProjectTab::SourceControl),
        ("tab-3", ProjectTab::Checks),
        ("tab-0", ProjectTab::Files),
    ] {
        click(cx, selector);
        draw(cx);
        rig.shell.read_with(cx, |shell, _| {
            assert!(
                shell.model().region_visible(Region::ProjectSidebar),
                "clicking {selector} inside overlay must not close the overlay"
            );
            assert_eq!(
                shell.source_control.tab, expected,
                "overlay click on {selector} selects {expected:?}"
            );
        });
    }
}

#[gpui::test]
fn project_sidebar_works_when_a_session_is_open_without_selected_workspace(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));
    let mut s1 = agent("s1", "w1", 10);
    s1.title = Some("Fix login".into());
    let mut s2 = agent("s2", "w1", 20);
    s2.title = Some("Polish sidebar".into());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![s1, s2]))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::ProjectEditsOffered(true))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::HistoryOffered(true))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::HistoryImportOffered(true))
        .expect("store listens");
    let mut staged = entry("src/main.rs");
    staged.staged = Some(ChangeKind::Modified);
    let mut changed = entry("README.md");
    changed.unstaged = Some(ChangeKind::Modified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![staged, changed])),
        }))
        .expect("store listens");
    cx.run_until_parked();

    // Open session s1 without ever setting selected_workspace.
    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s1", cx);
        shell.model.toggle_region(Region::ProjectSidebar);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell
            .model()
            .selected_workspace()
            .map(str::to_owned)),
        None,
        "opening a session leaves selected_workspace unset"
    );
    assert!(matches!(
        next(&mut rig),
        Command::GitWatch { workspace } if workspace == "w1"
    ));

    // Sessions tab lists project sessions, switches session on click, and opens Import history.
    click(cx, "tab-1");
    draw(cx);
    assert!(cx.debug_bounds("session-tab-row-s1").is_some());
    assert!(cx.debug_bounds("session-tab-row-s2").is_some());
    click(cx, "session-tab-row-s2");
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell
            .model()
            .snapshot()
            .active_session
            .clone()),
        Some("s2".to_owned())
    );
    click(cx, "button:sessions-import-history");
    draw(cx);
    assert!(
        rig.shell
            .read_with(cx, |shell, _| shell.history_import.is_some()),
        "Import history button opens dialog"
    );
    rig.shell.update(cx, |shell, cx| {
        shell.history_import = None;
        cx.notify();
    });
    draw(cx);

    // New session button returns to the Home start composer.
    click(cx, "button:sessions-new");
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell.model().canvas()),
        Canvas::Home(Mode::Workspaces)
    );

    // Re-open session s1 and verify Source control actions + opening diff over Canvas::Session.
    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s1", cx);
        cx.notify();
    });
    draw(cx);
    click(cx, "tab-2");
    draw(cx);
    assert!(cx.debug_bounds("button:project-base").is_some());
    assert!(cx.debug_bounds("button:project-remove").is_some());
    while rig.script.next().is_some() {}

    // Clicking a changed row opens the diff page over Canvas::Session and Back returns to the session.
    click(cx, "source-control-row-Changed-README.md");
    cx.run_until_parked();
    let Command::GitDiffFile { params, reply } = next(&mut rig) else {
        panic!("clicking README.md must send git.diff_file");
    };
    assert_eq!(params.workspace, "w1");
    assert_eq!(params.path, "README.md");
    let _ = reply.send(Ok(GitDiffFile {
        path: "README.md".into(),
        patch: Some("@@ -1 +1 @@\n-old\n+new\n".into()),
        binary: false,
        truncated: false,
        old_size: None,
        new_size: None,
        submodule: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("button:diff-back").is_some(),
        "diff page is visible even while a session is open"
    );
    click(cx, "button:diff-back");
    draw(cx);
    assert!(cx.debug_bounds("button:diff-back").is_none());

    // Stage and Unstage buttons on rows send the right RPCs.
    click(cx, "icon-button:source-control-stage-README.md");
    let Command::GitStage { params, reply } = next(&mut rig) else {
        panic!("stage button must send git.stage");
    };
    assert_eq!(params.paths, ["README.md"]);
    let _ = reply.send(Ok(()));
    cx.run_until_parked();
    draw(cx);

    click(cx, "icon-button:source-control-unstage-src/main.rs");
    let Command::GitUnstage { params, reply } = next(&mut rig) else {
        panic!("unstage button must send git.unstage");
    };
    assert_eq!(params.paths, ["src/main.rs"]);
    let _ = reply.send(Ok(()));
    cx.run_until_parked();
    draw(cx);

    // Discard button opens discard confirmation dialog.
    click(cx, "icon-button:source-control-discard-README.md");
    draw(cx);
    assert!(
        cx.debug_bounds("dialog-action").is_some(),
        "discard button opens confirm dialog"
    );
}

#[gpui::test]
fn files_tab_lists_expands_searches_and_opens_changed_file_diff(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));
    rig.updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::FileSearchOffered(true))
        .expect("store listens");
    let mut changed = entry("README.md");
    changed.unstaged = Some(ChangeKind::Modified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![changed])),
        }))
        .expect("store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.model.open_workspace("w1");
        shell.model.toggle_region(Region::ProjectSidebar);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    // Default tab is Files; drain GitWatch and answer root file.list.
    let mut answered_root = false;
    while let Some(cmd) = rig.script.next() {
        if let Command::Files(FileCommand::List { params, reply }) = cmd {
            assert_eq!(params.workspace, "w1");
            assert_eq!(params.path, None);
            let _ = reply.send(Ok(FileList {
                path: String::new(),
                entries: vec![
                    FileEntry {
                        name: "src".into(),
                        name_lossy: false,
                        kind: FileKind::Dir,
                        size: None,
                        modified_ms: None,
                    },
                    FileEntry {
                        name: "README.md".into(),
                        name_lossy: false,
                        kind: FileKind::File,
                        size: Some(42),
                        modified_ms: None,
                    },
                ],
                truncated: false,
            }));
            answered_root = true;
        }
    }
    assert!(answered_root, "Files tab sent root file.list");
    cx.run_until_parked();
    draw(cx);

    // Row 0 is folder `src` (folders sort first). Clicking it expands and fetches `src`.
    click(cx, "file-row-0");
    cx.run_until_parked();
    let Some(Command::Files(FileCommand::List { params, reply })) = rig.script.next() else {
        panic!("expanding folder src must call file.list for src");
    };
    assert_eq!(params.path.as_deref(), Some("src"));
    let _ = reply.send(Ok(FileList {
        path: "src".into(),
        entries: vec![FileEntry {
            name: "main.rs".into(),
            name_lossy: false,
            kind: FileKind::File,
            size: Some(100),
            modified_ms: None,
        }],
        truncated: false,
    }));
    cx.run_until_parked();
    draw(cx);

    // Now rows are: 0=src, 1=src/main.rs, 2=README.md. Clicking README.md selects it and opens its diff.
    click(cx, "file-row-2");
    cx.run_until_parked();
    let Some(Command::GitDiffFile { params, reply }) = rig.script.next() else {
        panic!("clicking changed file README.md in Files tab opens its diff");
    };
    assert_eq!(params.path, "README.md");
    let _ = reply.send(Ok(GitDiffFile {
        path: "README.md".into(),
        patch: Some("@@ -1 +1 @@\n-a\n+b\n".into()),
        binary: false,
        truncated: false,
        old_size: None,
        new_size: None,
        submodule: None,
    }));
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("files-selected-bar").is_some());
    assert!(cx.debug_bounds("button:files-copy-path").is_some());
    assert!(cx.debug_bounds("button:files-open-external").is_some());
    assert!(cx.debug_bounds("button:files-view-diff").is_some());

    // Copy path copies the selected relative path to clipboard.
    click(cx, "button:files-copy-path");
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("README.md".to_owned())
    );

    // Refresh button triggers a new root file.list call.
    click(cx, "icon-button:files-refresh");
    assert!(matches!(
        rig.script.next(),
        Some(Command::Files(FileCommand::List { params, .. })) if params.path.is_none()
    ));

    // Searching calls file.search and merges matches.
    rig.shell
        .update(cx, |shell, cx| shell.search_project_files("main", cx));
    cx.run_until_parked();
    let Some(Command::Files(FileCommand::Search { params, reply })) = rig.script.next() else {
        panic!("searching in Files tab must send file.search");
    };
    assert_eq!(params.query, "main");
    let _ = reply.send(Ok(FileSearch {
        matches: vec![FileMatch {
            path: "src/main.rs".into(),
            path_lossy: false,
            kind: FileKind::File,
        }],
        truncated: false,
    }));
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell
                .source_control
                .files
                .search_entries
                .as_ref()
                .map(Vec::len),
            Some(1)
        );
    });
}

#[gpui::test]
fn checks_tab_surfaces_live_failures_and_navigates_on_click(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));

    let mut conflicted = entry("Cargo.lock");
    conflicted.conflict = Some(ConflictKind::BothModified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![conflicted])),
        }))
        .expect("store listens");

    let mut errored = agent("s-err", "w1", 10);
    errored.title = Some("Broken agent".into());
    errored.activity = Some(Activity {
        state: ActivityState::Done,
        outcome: Some(Outcome::Failure),
        source: ActivitySource::Process,
        at_ms: 100,
        seen_at_ms: None,
    });
    errored.execution = Execution {
        state: TerminalState::Exited,
        exit: None,
    };
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![errored]))
        .expect("store listens");

    rig.updates
        .send(StoreUpdate::TerminalsResync(vec![Terminal {
            id: "t-fail".into(),
            workspace_id: "w1".into(),
            state: TerminalState::Exited,
            title: Some("cargo test".into()),
            cols: 80,
            rows: 24,
            pid: None,
            shell: "powershell".into(),
            cwd: "/repos/alpha".into(),
            created_at_ms: 1,
            exit: Some(TerminalExit {
                code: Some(1),
                signal: None,
                reason: ExitReason::Exited,
                at_ms: 2,
            }),
            holds_secrets: false,
            git_credential_guard: false,
        }]))
        .expect("store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.model.open_workspace("w1");
        shell.model.toggle_region(Region::ProjectSidebar);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    while rig.script.next().is_some() {}

    click(cx, "tab-3");
    draw(cx);
    assert!(cx.debug_bounds("check-row-0").is_some(), "conflict check");
    assert!(cx.debug_bounds("check-row-1").is_some(), "terminal check");
    assert!(cx.debug_bounds("check-row-2").is_some(), "session check");

    // Clicking the conflict check switches to Source control.
    click(cx, "check-row-0");
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell.source_control.tab),
        ProjectTab::SourceControl
    );

    // Back to Checks, clicking the failed terminal check opens Work panel on that terminal.
    click(cx, "tab-3");
    draw(cx);
    click(cx, "check-row-1");
    draw(cx);
    assert!(rig.shell.read_with(cx, |shell, _| {
        shell.model().region_visible(Region::WorkPanel)
    }));

    // Clicking the errored session check opens that session.
    click(cx, "check-row-2");
    draw(cx);
    assert_eq!(
        rig.shell.read_with(cx, |shell, _| shell
            .model()
            .snapshot()
            .active_session
            .clone()),
        Some("s-err".to_owned())
    );

    // Refresh checks button re-triggers git watch.
    while rig.script.next().is_some() {}
    click(cx, "icon-button:checks-refresh");
    assert!(matches!(
        rig.script.next(),
        Some(Command::GitUnwatch { .. })
    ));
    assert!(matches!(rig.script.next(), Some(Command::GitWatch { .. })));
}

#[gpui::test]
fn partially_staged_file_has_distinct_stage_and_unstage_buttons(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));
    let mut partial = entry("src/lib.rs");
    partial.staged = Some(ChangeKind::Modified);
    partial.unstaged = Some(ChangeKind::Modified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![partial])),
        }))
        .expect("store listens");
    open_panel(&rig, cx);
    while rig.script.next().is_some() {}

    let unstage_bounds = cx
        .debug_bounds("icon-button:source-control-unstage-src/lib.rs")
        .expect("unstage button is drawn");
    let stage_bounds = cx
        .debug_bounds("icon-button:source-control-stage-src/lib.rs")
        .expect("stage button is drawn");
    assert_ne!(
        unstage_bounds.origin, stage_bounds.origin,
        "staged and unstaged buttons must have distinct identities and bounds"
    );

    click(cx, "icon-button:source-control-unstage-src/lib.rs");
    let Command::GitUnstage { params, reply } = next(&mut rig) else {
        panic!("expected git.unstage");
    };
    assert_eq!(params.paths, ["src/lib.rs"]);
    let _ = reply.send(Ok(()));
    cx.run_until_parked();
    draw(cx);

    click(cx, "icon-button:source-control-stage-src/lib.rs");
    let Command::GitStage { params, reply } = next(&mut rig) else {
        panic!("expected git.stage");
    };
    assert_eq!(params.paths, ["src/lib.rs"]);
    let _ = reply.send(Ok(()));
    cx.run_until_parked();
}

#[gpui::test]
fn files_tab_single_click_previews_double_click_pins_and_edit_button_pins_modified_file(
    cx: &mut TestAppContext,
) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    use massorca_protocol::methods::files::FileRead;

    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));
    rig.updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    let mut changed = entry("dirty.rs");
    changed.unstaged = Some(ChangeKind::Modified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![changed])),
        }))
        .expect("store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.model.open_workspace("w1");
        shell.model.toggle_region(Region::ProjectSidebar);
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);

    while let Some(cmd) = rig.script.next() {
        if let Command::Files(FileCommand::List { reply, .. }) = cmd {
            let _ = reply.send(Ok(FileList {
                path: String::new(),
                entries: vec![
                    FileEntry {
                        name: "a.rs".into(),
                        name_lossy: false,
                        kind: FileKind::File,
                        size: Some(10),
                        modified_ms: None,
                    },
                    FileEntry {
                        name: "b.rs".into(),
                        name_lossy: false,
                        kind: FileKind::File,
                        size: Some(10),
                        modified_ms: None,
                    },
                    FileEntry {
                        name: "dirty.rs".into(),
                        name_lossy: false,
                        kind: FileKind::File,
                        size: Some(10),
                        modified_ms: None,
                    },
                ],
                truncated: false,
            }));
        }
    }
    cx.run_until_parked();
    draw(cx);

    // 0=a.rs, 1=b.rs, 2=dirty.rs. Single click a.rs -> ephemeral tab.
    click(cx, "file-row-0");
    cx.run_until_parked();
    let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
        panic!("expected file.read for a.rs");
    };
    let _ = reply.send(Ok(FileRead {
        path: "a.rs".into(),
        size: 8,
        offset: 0,
        content_base64: None,
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "a.rs");
        assert!(tabs[0].ephemeral);
    });

    // Single click b.rs -> replaces ephemeral slot.
    click(cx, "file-row-1");
    cx.run_until_parked();
    let Some(Command::Files(FileCommand::Read { reply, .. })) = rig.script.next() else {
        panic!("expected file.read for b.rs");
    };
    let _ = reply.send(Ok(FileRead {
        path: "b.rs".into(),
        size: 8,
        offset: 0,
        content_base64: None,
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "b.rs");
        assert!(tabs[0].ephemeral);
    });

    // Double click b.rs -> promotes to pinned.
    let row_b = cx.debug_bounds("file-row-1").unwrap().center();
    cx.simulate_event(MouseDownEvent {
        position: row_b,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(MouseUpEvent {
        position: row_b,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert!(!tabs[0].ephemeral);
    });

    // Single click modified dirty.rs -> opens diff; clicking Edit button opens pinned tab.
    click(cx, "file-row-2");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.source_control.files.selected_file.as_deref(),
            Some("dirty.rs")
        );
        assert!(shell.source_control.open.is_some());
    });
    while rig.script.next().is_some() {}
    draw(cx);
    click(cx, "button:files-edit");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 2);
        let dirty_tab = tabs.iter().find(|t| t.rel_path == "dirty.rs").unwrap();
        assert!(!dirty_tab.ephemeral);
    });
}

#[gpui::test]
fn diff_page_edit_and_show_anyway_actions_work(cx: &mut TestAppContext) {
    use super::source_control::{DiffLoad, OpenFile};
    use massorca_protocol::methods::git::diff::DiffTarget;
    use massorca_ui::components::diff_view::DiffStatus;

    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    cx.simulate_resize(size(px(1600.), px(900.)));
    rig.updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    let mut changed = entry("dirty.rs");
    changed.unstaged = Some(ChangeKind::Modified);
    rig.updates
        .send(StoreUpdate::Git(GitUpdate::Status {
            workspace: "w1".into(),
            result: Ok(status(vec![changed])),
        }))
        .expect("store listens");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        shell.model.open_workspace("w1");
        shell.open_file(
            OpenFile {
                path: "dirty.rs".into(),
                target: DiffTarget::Worktree,
                original_path: None,
                kind: ChangeKind::Modified,
            },
            cx,
        );
    });
    cx.run_until_parked();
    let Some(Command::GitDiffFile { reply, .. }) = rig.script.next() else {
        panic!("expected git.diff_file");
    };
    let _ = reply.send(Ok(GitDiffFile {
        path: "dirty.rs".into(),
        patch: Some("@@ -1,2 +1,2 @@\n-old\n+new\n".into()),
        binary: false,
        truncated: false,
        old_size: None,
        new_size: None,
        submodule: None,
    }));
    cx.run_until_parked();
    draw(cx);

    click(cx, "icon-button:diff-edit");
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].rel_path, "dirty.rs");
        assert!(!tabs[0].ephemeral);
    });

    rig.shell.update(cx, |shell, cx| {
        if let Some(DiffLoad::Ready { status, .. }) = shell.source_control.diff.as_mut() {
            *status = DiffStatus::Large { lines: 12_000 };
        }
        cx.notify();
    });
    cx.run_until_parked();
    draw(cx);
    rig.shell
        .update(cx, |shell, cx| shell.show_large_diff_anyway(cx));
    rig.shell.read_with(cx, |shell, _| {
        assert!(matches!(
            shell.source_control.diff,
            Some(DiffLoad::Ready {
                status: DiffStatus::Ready,
                ..
            })
        ));
    });
}
