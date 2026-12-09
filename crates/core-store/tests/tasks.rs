//! Tasks: the rows, their links to a team, bot and project, and what a removal of those does to them.

use massorca_core_store::{
    BotRow, Store, StoreError, TaskDetails, TaskOrigin, TaskOutcome, TaskRow, TeamProjectRow,
    TeamRow, new_id, now_ms,
};

fn store() -> Store {
    Store::open_in_memory().expect("in-memory store opens")
}

fn team_row(name: &str) -> TeamRow {
    TeamRow {
        id: new_id(),
        name: name.to_owned(),
        purpose: String::new(),
        character: "triangle".to_owned(),
        access: "full".to_owned(),
        workspaces: false,
        created_at: now_ms(),
    }
}

fn bot_row(team_id: &str, name: &str) -> BotRow {
    BotRow {
        id: new_id(),
        team_id: team_id.to_owned(),
        name: name.to_owned(),
        job: "Writes the parser".to_owned(),
        kind: "claude".to_owned(),
        model: None,
        effort: None,
        lead: false,
        created_at: now_ms(),
    }
}

fn project_row(team_id: &str, name: &str) -> TeamProjectRow {
    TeamProjectRow {
        source_project_id: None,
        code_source: None,
        archived_at: None,
        id: new_id(),
        team_id: team_id.to_owned(),
        name: name.to_owned(),
        goal: String::new(),
        brief: String::new(),
        created_at: now_ms(),
    }
}

fn task_row(team_id: &str, title: &str, created_at: i64) -> TaskRow {
    TaskRow {
        id: new_id(),
        team_id: team_id.to_owned(),
        project_id: None,
        bot_id: None,
        title: title.to_owned(),
        body: String::new(),
        origin: TaskOrigin::Cli,
        session_id: None,
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        created_at,
        updated_at: created_at,
    }
}

#[test]
fn task_round_trips_with_its_origin_outcome_and_error() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = TaskRow {
        body: "Parse the header first.".to_owned(),
        origin: TaskOrigin::Room,
        session_id: Some("session-1".to_owned()),
        outcome: Some(TaskOutcome::Failure),
        error: Some("the agent refused".to_owned()),
        ..task_row(&team.id, "parse", 10)
    };
    store.insert_task(&row).unwrap();

    assert_eq!(store.get_task(&row.id).unwrap(), Some(row.clone()));
    assert_eq!(store.get_task("missing").unwrap(), None);
    assert_eq!(store.list_tasks(Some(&team.id)).unwrap(), vec![row]);
}

#[test]
fn list_tasks_filters_by_team_and_orders_by_creation() {
    let store = store();
    let alpha = team_row("alpha");
    let beta = team_row("beta");
    store.insert_team(&alpha).unwrap();
    store.insert_team(&beta).unwrap();
    let second = task_row(&alpha.id, "second", 20);
    let first = task_row(&alpha.id, "first", 10);
    let elsewhere = task_row(&beta.id, "elsewhere", 5);
    store.insert_task(&second).unwrap();
    store.insert_task(&first).unwrap();
    store.insert_task(&elsewhere).unwrap();

    assert_eq!(
        store.list_tasks(Some(&alpha.id)).unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(store.list_tasks(None).unwrap().len(), 3);
}

#[test]
fn list_tasks_of_a_bot_or_a_project_names_only_its_links() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let mara = bot_row(&team.id, "mara");
    store.insert_bot(&mara).unwrap();
    let parser = project_row(&team.id, "parser");
    store.insert_team_project(&parser).unwrap();
    let linked = TaskRow {
        bot_id: Some(mara.id.clone()),
        project_id: Some(parser.id.clone()),
        ..task_row(&team.id, "linked", 10)
    };
    store.insert_task(&linked).unwrap();
    store.insert_task(&task_row(&team.id, "loose", 20)).unwrap();

    assert_eq!(
        store.list_tasks_of_bot(&mara.id).unwrap(),
        vec![linked.clone()]
    );
    assert_eq!(
        store.list_tasks_of_project(&parser.id).unwrap(),
        vec![linked]
    );
}

#[test]
fn delete_task_removes_only_that_task() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let gone = task_row(&team.id, "gone", 10);
    let kept = task_row(&team.id, "kept", 20);
    store.insert_task(&gone).unwrap();
    store.insert_task(&kept).unwrap();

    assert!(store.delete_task(&gone.id).unwrap());
    assert!(!store.delete_task(&gone.id).unwrap());
    assert_eq!(store.list_tasks(Some(&team.id)).unwrap(), vec![kept]);
}

#[test]
fn removing_a_bot_or_a_project_leaves_its_tasks_without_that_link() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let mara = bot_row(&team.id, "mara");
    store.insert_bot(&mara).unwrap();
    let parser = project_row(&team.id, "parser");
    store.insert_team_project(&parser).unwrap();
    let row = TaskRow {
        bot_id: Some(mara.id.clone()),
        project_id: Some(parser.id.clone()),
        ..task_row(&team.id, "parse", 10)
    };
    store.insert_task(&row).unwrap();

    assert!(store.delete_bot(&mara.id).unwrap());
    assert!(store.delete_team_project(&parser.id).unwrap());

    let found = store.get_task(&row.id).unwrap().unwrap();
    assert_eq!((found.bot_id, found.project_id), (None, None));
    assert_eq!(found.title, "parse");
}

#[test]
fn deleting_a_team_removes_its_bots_projects_and_tasks_and_keeps_other_teams() {
    let store = store();
    let team = team_row("alpha");
    let other = team_row("beta");
    store.insert_team(&team).unwrap();
    store.insert_team(&other).unwrap();
    let mara = bot_row(&team.id, "mara");
    store.insert_bot(&mara).unwrap();
    let parser = project_row(&team.id, "parser");
    store.insert_team_project(&parser).unwrap();
    let task = TaskRow {
        bot_id: Some(mara.id.clone()),
        project_id: Some(parser.id.clone()),
        ..task_row(&team.id, "parse", 10)
    };
    store.insert_task(&task).unwrap();
    let kept = task_row(&other.id, "kept", 20);
    store.insert_task(&kept).unwrap();

    assert!(store.delete_team(&team.id).unwrap());

    assert_eq!(store.get_bot(&mara.id).unwrap(), None);
    assert_eq!(store.get_team_project(&parser.id).unwrap(), None);
    assert_eq!(store.get_task(&task.id).unwrap(), None);
    assert_eq!(store.get_task(&kept.id).unwrap(), Some(kept));
}

#[test]
fn a_task_must_name_an_existing_team_bot_and_project() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();

    let orphan_team = task_row("missing-team", "orphan", 10);
    assert!(matches!(
        store.insert_task(&orphan_team),
        Err(StoreError::Constraint { .. })
    ));

    let missing_bot = TaskRow {
        bot_id: Some("missing-bot".to_owned()),
        ..task_row(&team.id, "bot", 20)
    };
    assert!(matches!(
        store.insert_task(&missing_bot),
        Err(StoreError::Constraint { .. })
    ));

    let missing_project = TaskRow {
        project_id: Some("missing-project".to_owned()),
        ..task_row(&team.id, "project", 30)
    };
    assert!(matches!(
        store.insert_task(&missing_project),
        Err(StoreError::Constraint { .. })
    ));
    assert_eq!(store.list_tasks(None).unwrap(), Vec::<TaskRow>::new());
}

#[test]
fn a_start_error_is_recorded_and_a_session_link_clears_it_once() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();

    assert!(
        store
            .set_task_start_error(&row.id, "agent.kind_not_found", "no such agent kind", 20)
            .unwrap()
    );
    let failed = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(failed.error.as_deref(), Some("no such agent kind"));
    assert_eq!(failed.error_code.as_deref(), Some("agent.kind_not_found"));
    assert_eq!(failed.updated_at, 20);

    assert!(store.link_task_session(&row.id, "session-1", 30).unwrap());
    let linked = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(linked.session_id.as_deref(), Some("session-1"));
    assert_eq!(linked.error, None);
    assert_eq!(linked.error_code, None);
    assert_eq!(linked.updated_at, 30);

    // A second start finds the task linked: neither the link nor an error replaces it.
    assert!(!store.link_task_session(&row.id, "session-2", 40).unwrap());
    assert!(
        !store
            .set_task_start_error(&row.id, "bot.busy", "late failure", 40)
            .unwrap()
    );
    let kept = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(kept.session_id.as_deref(), Some("session-1"));
    assert_eq!(kept.error, None);

    assert!(!store.link_task_session("missing", "session-3", 50).unwrap());
}

#[test]
fn a_session_finds_its_task_and_latches_its_outcome_once() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = TaskRow {
        session_id: Some("session-1".to_owned()),
        ..task_row(&team.id, "parse", 10)
    };
    store.insert_task(&row).unwrap();

    assert_eq!(
        store.find_task_by_session("session-1").unwrap(),
        Some(row.clone())
    );
    assert_eq!(store.find_task_by_session("session-9").unwrap(), None);

    // Only the session the task is linked to can latch it.
    assert!(
        !store
            .latch_task_outcome(&row.id, "session-9", TaskOutcome::Failure, 20)
            .unwrap()
    );
    assert!(
        store
            .latch_task_outcome(&row.id, "session-1", TaskOutcome::Success, 30)
            .unwrap()
    );
    let latched = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(latched.outcome, Some(TaskOutcome::Success));
    assert_eq!(latched.updated_at, 30);

    // The first latch stands: a later one, of any outcome, changes nothing.
    assert!(
        !store
            .latch_task_outcome(&row.id, "session-1", TaskOutcome::Failure, 40)
            .unwrap()
    );
    assert_eq!(store.get_task(&row.id).unwrap(), Some(latched));
}

#[test]
fn a_reopened_task_is_not_latched_by_the_session_it_let_go() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = TaskRow {
        session_id: Some("session-1".to_owned()),
        ..task_row(&team.id, "parse", 10)
    };
    store.insert_task(&row).unwrap();
    // What task.reopen writes: the session link and the outcome are cleared.
    assert!(store.reopen_task(&row.id, Some("session-1"), 20).unwrap());
    let reopened = TaskRow {
        session_id: None,
        updated_at: 20,
        ..row.clone()
    };

    assert_eq!(store.find_task_by_session("session-1").unwrap(), None);
    assert!(
        !store
            .latch_task_outcome(&row.id, "session-1", TaskOutcome::Success, 30)
            .unwrap()
    );
    assert_eq!(store.get_task(&row.id).unwrap(), Some(reopened));
}

#[test]
fn a_details_update_never_touches_the_session_outcome_or_error() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let mara = bot_row(&team.id, "mara");
    store.insert_bot(&mara).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();
    // A start links the session after the update read the row.
    assert!(store.link_task_session(&row.id, "session-1", 20).unwrap());

    assert!(
        store
            .update_task_details(
                &row.id,
                &TaskDetails {
                    bot: Some(Some(&mara.id)),
                    title: Some("parse the body"),
                    body: Some("all of it"),
                    ..TaskDetails::default()
                },
                30
            )
            .unwrap()
    );

    let found = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(found.session_id.as_deref(), Some("session-1"));
    assert_eq!(found.title, "parse the body");
    assert_eq!(found.body, "all of it");
    assert_eq!(found.bot_id.as_deref(), Some(mara.id.as_str()));
    assert_eq!(found.updated_at, 30);
    // A title-only update leaves the bot another call set after it read the row.
    assert!(
        store
            .update_task_details(
                &row.id,
                &TaskDetails {
                    title: Some("parse again"),
                    ..TaskDetails::default()
                },
                35
            )
            .unwrap()
    );
    let kept = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(kept.title, "parse again");
    assert_eq!(kept.body, "all of it");
    assert_eq!(kept.bot_id.as_deref(), Some(mara.id.as_str()));
    assert!(
        !store
            .update_task_details(
                "missing",
                &TaskDetails {
                    title: Some("gone"),
                    ..TaskDetails::default()
                },
                40
            )
            .unwrap()
    );
}

#[test]
fn done_and_reopen_are_refused_when_the_session_changed_since_it_was_read() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();
    assert!(store.link_task_session(&row.id, "session-1", 20).unwrap());

    // Both calls read the task before the link: no session.
    assert!(
        !store
            .set_task_outcome(&row.id, TaskOutcome::Success, None, 30)
            .unwrap()
    );
    assert!(!store.reopen_task(&row.id, None, 30).unwrap());
    let kept = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!(kept.session_id.as_deref(), Some("session-1"));
    assert_eq!(kept.outcome, None);

    assert!(
        store
            .set_task_outcome(&row.id, TaskOutcome::Success, Some("session-1"), 40)
            .unwrap()
    );
    assert_eq!(
        store.get_task(&row.id).unwrap().expect("task").outcome,
        Some(TaskOutcome::Success)
    );
    assert!(store.reopen_task(&row.id, Some("session-1"), 50).unwrap());
    let reopened = store.get_task(&row.id).unwrap().expect("task");
    assert_eq!((reopened.session_id, reopened.outcome), (None, None));
    assert_eq!(reopened.updated_at, 50);
}

#[test]
fn a_start_attempt_is_set_once_reused_and_cleared_when_settled() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();

    let first = store
        .begin_task_start_attempt(&row.id, "attempt-1")
        .unwrap();
    assert_eq!(first.as_deref(), Some("attempt-1"));
    // A failed start that left a live run keeps the attempt, and a recorded error does not change it.
    assert!(
        store
            .set_task_start_error(&row.id, "internal", "link failed", 20)
            .unwrap()
    );
    let retry = store
        .begin_task_start_attempt(&row.id, "attempt-2")
        .unwrap();
    assert_eq!(retry.as_deref(), Some("attempt-1"));

    // Settled without a live run: only the attempt it names is cleared.
    assert!(!store.end_task_start_attempt(&row.id, "attempt-2").unwrap());
    assert!(store.end_task_start_attempt(&row.id, "attempt-1").unwrap());
    let next = store
        .begin_task_start_attempt(&row.id, "attempt-3")
        .unwrap();
    assert_eq!(next.as_deref(), Some("attempt-3"));

    // A link settles the attempt too.
    assert!(store.link_task_session(&row.id, "session-1", 30).unwrap());
    assert!(!store.end_task_start_attempt(&row.id, "attempt-3").unwrap());

    assert_eq!(
        store
            .begin_task_start_attempt("missing", "attempt-4")
            .unwrap(),
        None
    );
}

#[test]
fn a_task_marked_finished_before_its_link_is_never_linked() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();
    assert!(
        store
            .set_task_outcome(&row.id, TaskOutcome::Success, None, 20)
            .unwrap()
    );

    assert!(!store.link_task_session(&row.id, "session-1", 30).unwrap());

    let found = store.get_task(&row.id).unwrap().unwrap();
    assert_eq!(found.session_id, None);
    assert_eq!(found.outcome, Some(TaskOutcome::Success));
}

#[test]
fn the_pending_start_attempt_is_read_without_changing_it() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();
    assert_eq!(store.task_start_attempt(&row.id).unwrap(), None);

    store
        .begin_task_start_attempt(&row.id, "attempt-1")
        .unwrap();

    assert_eq!(
        store.task_start_attempt(&row.id).unwrap().as_deref(),
        Some("attempt-1")
    );
    assert_eq!(store.task_start_attempt("missing").unwrap(), None);
}

#[test]
fn failed_starts_are_counted_until_a_link_or_a_reopen_resets_them() {
    let store = store();
    let team = team_row("alpha");
    store.insert_team(&team).unwrap();
    let row = task_row(&team.id, "parse", 10);
    store.insert_task(&row).unwrap();
    assert_eq!(store.task_start_failures(&row.id).unwrap(), 0);

    for at in [20, 21] {
        store
            .set_task_start_error(&row.id, "agent.kind_not_found", "no such agent kind", at)
            .unwrap();
    }
    assert_eq!(store.task_start_failures(&row.id).unwrap(), 2);

    // A successful start resets the count.
    assert!(store.link_task_session(&row.id, "session-1", 30).unwrap());
    assert_eq!(store.task_start_failures(&row.id).unwrap(), 0);

    // So does a reopen.
    assert!(store.reopen_task(&row.id, Some("session-1"), 40).unwrap());
    store
        .set_task_start_error(&row.id, "agent.kind_not_found", "no such agent kind", 50)
        .unwrap();
    assert_eq!(store.task_start_failures(&row.id).unwrap(), 1);
    assert!(store.reopen_task(&row.id, None, 60).unwrap());
    assert_eq!(store.task_start_failures(&row.id).unwrap(), 0);
    assert_eq!(store.task_start_failures("missing").unwrap(), 0);
}
