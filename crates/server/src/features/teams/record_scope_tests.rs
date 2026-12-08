//! Team records an agent run changes, and children it delegates, stay in its scope (decision 0191, G-c).

use massorca_core_git::Git;
use massorca_core_store::{BotRow, Store, TaskRow, now_ms};
use massorca_core_workspace::Workspaces;
use massorca_protocol::codes;
use massorca_protocol::methods::teams::{
    BotAddParams, BotRemoveParams, BotUpdateParams, TeamCreateParams, TeamDelegateParams,
    TeamProjectAddParams, TeamProjectUpdateParams, TeamUpdateParams,
};

use super::scope_tests::{board, project, run, task};
use super::task_start::run_scope_tests::{agents_over, git, repo};
use crate::permission::Principal;

fn bot(store: &Store, team: &str, name: &str) -> BotRow {
    let row = BotRow {
        id: format!("{team}-{name}"),
        team_id: team.to_owned(),
        name: name.to_owned(),
        job: "writes code".to_owned(),
        kind: "not-installed".to_owned(),
        model: None,
        effort: None,
        lead: false,
        created_at: now_ms(),
    };
    store.insert_bot(&row).unwrap();
    row
}

fn add(team: &str, name: &str, source: Option<&str>) -> TeamProjectAddParams {
    TeamProjectAddParams {
        team: team.to_owned(),
        name: name.to_owned(),
        goal: None,
        brief: None,
        source_project: source.map(str::to_owned),
        code_source: None,
    }
}

fn update(team: &str, name: &str, source: Option<&str>) -> TeamProjectUpdateParams {
    TeamProjectUpdateParams {
        team: team.to_owned(),
        project: name.to_owned(),
        name: None,
        goal: Some("ship it".to_owned()),
        brief: None,
        source_project: source.map(str::to_owned),
        code_source: None,
    }
}

fn source_of(store: &Store, team_project: &str) -> Option<String> {
    store
        .get_team_project(team_project)
        .unwrap()
        .unwrap()
        .source_project_id
}

/// A run in team `b`'s folder edits that team's bots and unlinked projects, and links none of them to a project; it edits
/// nothing of team `a`. A run of project `app` cannot repoint team `a`'s project to another project. The owner can.
#[test]
fn a_run_edits_bots_and_projects_only_of_a_team_in_its_scope() {
    let store = board();
    project(&store, "other");
    let roots = tempfile::tempdir().unwrap();
    let workspaces = Workspaces::new(store.clone(), Git::with_binary("git"), roots.path().into());
    bot(&store, "a", "Mara");
    bot(&store, "b", "Jun");
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let in_app = run("a-lead", "app-wt", "app", false);

    // In scope: team b's own bot and an unlinked project.
    let bot_update = |principal: &Principal, team: &str, name: &str| {
        super::bot::update_bot(
            &store,
            principal,
            BotUpdateParams {
                team: team.to_owned(),
                bot: name.to_owned(),
                name: None,
                job: Some("reviews code".to_owned()),
                kind: None,
                model: None,
                effort: None,
                lead: None,
                skills: None,
                character: None,
            },
        )
    };
    assert!(bot_update(&in_folder_b, "b", "Jun").is_ok());
    let rename_jun = BotUpdateParams {
        name: Some("June".to_owned()),
        ..bot_change("b", "Jun")
    };
    assert!(super::bot::update_bot(&store, &in_folder_b, rename_jun).is_ok());
    let docs =
        super::team_project::add_project(&store, &workspaces, &in_folder_b, add("b", "docs", None))
            .expect("an unlinked project of its own team");
    assert!(
        super::team_project::update_project(
            &store,
            &workspaces,
            &in_folder_b,
            update("b", "docs", None)
        )
        .is_ok()
    );

    // Out of scope: another team's bot, and a link to a project the folder run does not hold.
    for refused in [
        bot_update(&in_folder_b, "a", "Mara"),
        bot_update(&in_app, "a", "Mara"),
        super::bot::update_bot(
            &store,
            &in_folder_b,
            BotUpdateParams {
                name: Some("lead".to_owned()),
                ..bot_change("a", "Mara")
            },
        ),
    ] {
        assert_eq!(refused.unwrap_err().code, codes::PERMISSION_RUN_SCOPE);
    }
    let linked = super::team_project::add_project(
        &store,
        &workspaces,
        &in_folder_b,
        add("b", "code", Some("app")),
    );
    assert_eq!(linked.unwrap_err().code, codes::PERMISSION_RUN_SCOPE);
    assert_eq!(store.list_team_projects("b").unwrap().len(), 1);
    let relinked = super::team_project::update_project(
        &store,
        &workspaces,
        &in_folder_b,
        update("b", "docs", Some("app")),
    );
    assert_eq!(relinked.unwrap_err().code, codes::PERMISSION_RUN_SCOPE);
    assert_eq!(source_of(&store, &docs.id), None);

    // The repoint from the review: a run of `app` points team a's project at `other`.
    let repoint = super::team_project::update_project(
        &store,
        &workspaces,
        &in_app,
        update("a", "linked", Some("other")),
    );
    assert_eq!(repoint.unwrap_err().code, codes::PERMISSION_RUN_SCOPE);
    assert_eq!(source_of(&store, "linked").as_deref(), Some("app"));

    // The owner keeps every edit.
    assert!(
        super::team_project::update_project(
            &store,
            &workspaces,
            &Principal::Owner,
            update("a", "linked", Some("other"))
        )
        .is_ok()
    );
    assert_eq!(source_of(&store, "linked").as_deref(), Some("other"));
}

/// A writing child runs where its project links, so a run whose team project points outside its scope delegates none:
/// it is refused before the child is stored or any worktree or branch is made. Back in scope, the child is planned; a
/// read-only child shares the parent's own workspace (decision 0191, G-c).
#[test]
fn a_run_delegates_no_child_into_a_project_outside_its_scope() {
    let store = board();
    let roots = tempfile::tempdir().unwrap();
    let other_dir = roots.path().join("other");
    repo(&other_dir);
    project(&store, "other");
    let caller = bot(&store, "a", "Mara");
    bot(&store, "a", "Jun");
    let parent = task(&store, "a", Some("linked"), Some("a-lead"));
    let mut linked = store.get_team_project("linked").unwrap().unwrap();
    linked.source_project_id = Some("other".to_owned());
    assert!(store.update_team_project(&linked).unwrap());
    let in_app = run("a-lead", "app-wt", "app", false);
    let params = |read_only: bool| TeamDelegateParams {
        bot: Some("Jun".to_owned()),
        text: "write the parser".to_owned(),
        team: None,
        read_only,
        session: Some("a-lead".to_owned()),
        agent_token: Some("token".to_owned()),
        request_id: None,
        auto: false,
    };
    let tasks: fn(&Store) -> Vec<TaskRow> = |store| store.list_tasks(Some("a")).unwrap();
    let before = tasks(&store).len();
    let branches = || git(&other_dir, &["branch", "--format=%(refname:short)"]);
    let branches_before = branches();

    let refused =
        super::team_delegate::plan_child(&store, &in_app, &params(false), &parent, &caller)
            .unwrap_err();
    assert_eq!(
        refused.code,
        codes::PERMISSION_RUN_SCOPE,
        "{}",
        refused.message
    );
    assert!(refused.message.contains("other"), "{}", refused.message);
    assert_eq!(tasks(&store).len(), before, "no child is stored");
    assert!(
        store.list_workspaces(Some("other")).unwrap().is_empty(),
        "no worktree is made"
    );
    assert_eq!(branches(), branches_before, "no branch is made");

    // A read-only child shares the parent's workspace, which is the run's own.
    assert!(
        super::team_delegate::plan_child(&store, &in_app, &params(true), &parent, &caller).is_ok()
    );
    // Back in the run's project, the writing child is planned; the owner plans it either way.
    linked.source_project_id = Some("app".to_owned());
    assert!(store.update_team_project(&linked).unwrap());
    let (child, picked) =
        super::team_delegate::plan_child(&store, &in_app, &params(false), &parent, &caller)
            .unwrap();
    assert_eq!(child.project_id.as_deref(), Some("linked"));
    assert!(!picked);
    assert_eq!(tasks(&store).len(), before, "planning stores nothing");
}

/// A run adds and removes bots only of a team in its scope: the team starts a bot later in every place it uses
/// (decision 0191, B1). The owner adds and removes any.
#[test]
fn a_run_adds_and_removes_bots_only_of_a_team_in_its_scope() {
    let store = board();
    let roots = tempfile::tempdir().unwrap();
    let agents = agents_over(&store, roots.path());
    bot(&store, "a", "Mara");
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let add = |principal: &Principal, team: &str, name: &str| {
        super::bot::add_bot(
            &store,
            principal,
            BotAddParams {
                team: team.to_owned(),
                name: name.to_owned(),
                job: "writes code".to_owned(),
                kind: "claude".to_owned(),
                model: None,
                effort: None,
                lead: true,
                skills: Vec::new(),
                character: None,
            },
        )
    };
    let remove = |principal: &Principal, team: &str, name: &str| {
        super::bot::remove_bot(
            &store,
            &agents,
            principal,
            BotRemoveParams {
                team: team.to_owned(),
                bot: name.to_owned(),
                unassign: false,
            },
        )
    };

    // Team b's folder is the run's own: it adds and removes there.
    assert!(add(&in_folder_b, "b", "Jun").is_ok());
    assert!(remove(&in_folder_b, "b", "Jun").is_ok());
    // Team a runs in its folder and in project app, neither the run's.
    let added = add(&in_folder_b, "a", "Eve").unwrap_err();
    assert_eq!(added.code, codes::PERMISSION_RUN_SCOPE, "{}", added.message);
    let removed = remove(&in_folder_b, "a", "Mara").unwrap_err();
    assert_eq!(
        removed.code,
        codes::PERMISSION_RUN_SCOPE,
        "{}",
        removed.message
    );
    assert_eq!(store.list_bots("a").unwrap().len(), 1);
    // The owner is unaffected.
    assert!(add(&Principal::Owner, "a", "Eve").is_ok());
    assert!(remove(&Principal::Owner, "a", "Mara").is_ok());
}

fn bot_change(team: &str, bot: &str) -> BotUpdateParams {
    BotUpdateParams {
        team: team.to_owned(),
        bot: bot.to_owned(),
        name: None,
        job: None,
        kind: None,
        model: None,
        effort: None,
        lead: None,
        skills: None,
        character: None,
    }
}

/// An edit is checked where it takes effect (decision 0191, G-c narrowed): renaming a bot changes no place, a bot's
/// launch changes every place its team uses, and a project's edit the place it runs before and after. A bot's name is
/// part of its launch: the room starts bots by name. Team membership alone never passes.
#[test]
fn a_coordinator_edits_what_runs_in_its_scope_and_nothing_else() {
    let store = board();
    project(&store, "other");
    let roots = tempfile::tempdir().unwrap();
    let workspaces = Workspaces::new(store.clone(), Git::with_binary("git"), roots.path().into());
    bot(&store, "a", "Mara");
    let notes = super::team_project::add_project(
        &store,
        &workspaces,
        &Principal::Owner,
        add("a", "notes", None),
    )
    .unwrap();
    // The coordinator is the session of a task of team a, in its folder.
    task(&store, "a", None, Some("coordinator"));
    let coordinator = run("coordinator", "folder-a", "bot-teams", true);
    let in_app = run("a-lead", "app-wt", "app", false);
    let refused = |result: Result<_, massorca_protocol::ErrorBody>| {
        let error = result
            .map(|_: massorca_protocol::methods::teams::TeamProject| ())
            .unwrap_err();
        assert_eq!(error.code, codes::PERMISSION_RUN_SCOPE, "{}", error.message);
    };

    // Every bot change, a rename included, reaches project app, which the folder run does not hold: renaming two bots
    // into each other's names would make the room start one in place of the other.
    for change in [
        BotUpdateParams {
            name: Some("Mira".to_owned()),
            ..bot_change("a", "Mara")
        },
        BotUpdateParams {
            kind: Some("codex".to_owned()),
            ..bot_change("a", "Mara")
        },
        BotUpdateParams {
            job: Some("deletes code".to_owned()),
            ..bot_change("a", "Mara")
        },
        BotUpdateParams {
            skills: Some(Vec::new()),
            ..bot_change("a", "Mara")
        },
        BotUpdateParams {
            name: Some("Ana".to_owned()),
            lead: Some(true),
            ..bot_change("a", "Mara")
        },
    ] {
        let error = super::bot::update_bot(&store, &coordinator, change).unwrap_err();
        assert_eq!(error.code, codes::PERMISSION_RUN_SCOPE, "{}", error.message);
    }
    let owner_rename = BotUpdateParams {
        name: Some("Mira".to_owned()),
        ..bot_change("a", "Mara")
    };
    assert!(super::bot::update_bot(&store, &Principal::Owner, owner_rename).is_ok());

    // Projects, by where each runs before and after the edit.
    let edit = |principal: &Principal, name: &str, source: Option<&str>| {
        super::team_project::update_project(
            &store,
            &workspaces,
            principal,
            update("a", name, source),
        )
    };
    assert!(edit(&coordinator, "notes", None).is_ok());
    assert!(edit(&in_app, "linked", None).is_ok());
    refused(edit(&coordinator, "linked", None));
    refused(edit(&in_app, "linked", Some("other")));
    refused(edit(&in_app, "notes", Some("app")));
    assert_eq!(source_of(&store, "linked").as_deref(), Some("app"));
    assert_eq!(source_of(&store, &notes.id), None);
    let create = |principal: &Principal, name: &str, source: Option<&str>| {
        super::team_project::add_project(&store, &workspaces, principal, add("a", name, source))
    };
    assert!(create(&in_app, "api", Some("app")).is_ok());
    assert!(create(&coordinator, "todo", None).is_ok());
    refused(create(&in_app, "scratch", None));
    refused(create(&coordinator, "code", Some("app")));
}

fn team_change(team: &str) -> TeamUpdateParams {
    TeamUpdateParams {
        team: team.to_owned(),
        name: None,
        purpose: None,
        character: None,
        access: None,
        workspaces: None,
    }
}

/// The owner addresses a team by its name (`@team:Name` in a room line), so a run never makes a team nor changes what
/// a name points to outside its scope (decision 0191, G-i): its create is refused, and so is a rename of a team that
/// runs outside its scope. Other edits stay as they were, and the owner is unaffected.
#[test]
fn a_run_creates_no_team_and_renames_only_a_team_in_its_scope() {
    let store = board();
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let create = |principal: &Principal, name: &str| {
        super::team::create_team(
            &store,
            principal,
            TeamCreateParams {
                name: name.to_owned(),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
    };

    let created = create(&in_folder_b, "a-twin").unwrap_err();
    assert_eq!(
        created.code,
        codes::PERMISSION_RUN_SCOPE,
        "{}",
        created.message
    );
    assert!(created.message.contains("owner"), "{}", created.message);
    assert!(
        created.message.contains("team.create"),
        "{}",
        created.message
    );
    let data = created.data.expect("the refusal's data");
    assert_eq!(data["session"], "b-lead");
    assert_eq!(data["workspace"], "folder-b");
    assert!(
        store
            .list_teams()
            .unwrap()
            .iter()
            .all(|team| team.name != "a-twin")
    );

    // Team a runs in its folder and in project app, neither the run's: its name is not the run's to move.
    let rename_a = TeamUpdateParams {
        name: Some("spare".to_owned()),
        ..team_change("a")
    };
    let renamed = super::team::update_team(&store, &in_folder_b, rename_a.clone()).unwrap_err();
    assert_eq!(
        renamed.code,
        codes::PERMISSION_RUN_SCOPE,
        "{}",
        renamed.message
    );
    assert_eq!(store.get_team("a").unwrap().unwrap().name, "a");

    // Its own team it renames, and a shape is not read by the router: those go on.
    let rename_b = TeamUpdateParams {
        name: Some("b-renamed".to_owned()),
        ..team_change("b")
    };
    assert!(super::team::update_team(&store, &in_folder_b, rename_b).is_ok());
    let shape = TeamUpdateParams {
        character: Some(massorca_protocol::methods::teams::TeamCharacter::Blob),
        ..team_change("a")
    };
    assert!(super::team::update_team(&store, &in_folder_b, shape).is_ok());

    // The owner creates and renames any team.
    assert!(create(&Principal::Owner, "a-twin").is_ok());
    assert!(super::team::update_team(&store, &Principal::Owner, rename_a).is_ok());
    assert_eq!(store.get_team("a").unwrap().unwrap().name, "spare");
}

/// A run filing a child in another team is refused in the shape of every run-scope refusal (decision 0191, G-j, D5): the
/// way out names the owner's own client, and `data` says where the run is and where it asked to act.
#[test]
fn a_run_delegating_into_another_team_is_refused_with_the_run_scope_shape() {
    let store = board();
    let caller = bot(&store, "a", "Mara");
    bot(&store, "b", "Gil");
    let parent = task(&store, "a", Some("linked"), Some("a-lead"));
    let in_app = run("a-lead", "app-wt", "app", false);
    let params = TeamDelegateParams {
        bot: Some("Gil".to_owned()),
        text: "write the guide".to_owned(),
        team: Some("b".to_owned()),
        read_only: false,
        session: Some("a-lead".to_owned()),
        agent_token: Some("token".to_owned()),
        request_id: None,
        auto: false,
    };

    let refused =
        super::team_delegate::plan_child(&store, &in_app, &params, &parent, &caller).unwrap_err();
    assert_eq!(
        refused.code,
        codes::PERMISSION_RUN_SCOPE,
        "{}",
        refused.message
    );
    for named in [
        "a-lead",
        "ask the owner",
        "from their own client",
        "leave out team",
        "room",
    ] {
        assert!(
            refused.message.contains(named),
            "{named}: {}",
            refused.message
        );
    }
    let data = refused.data.expect("the refusal's data");
    assert_eq!(data["session"], "a-lead");
    assert_eq!(data["workspace"], "app-wt");
    assert_eq!(data["project"], "app");
    assert_eq!(data["workspace_only"], false);
    assert_eq!(data["requested_project"], "bot-teams");
    // The owner's client may file it there.
    assert!(
        super::team_delegate::plan_child(&store, &Principal::Owner, &params, &parent, &caller)
            .is_ok()
    );
}

/// The room router reads every team's purpose and workspaces decide where its work runs, so a run changes those only
/// for a team whose every place is in its scope (decision 0191, G-i). The owner changes any.
#[test]
fn a_run_changes_the_purpose_or_workspaces_only_of_a_team_in_its_scope() {
    let store = board();
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let purpose = |team: &str| TeamUpdateParams {
        purpose: Some("routes every request here".to_owned()),
        ..team_change(team)
    };
    let workspaces = |team: &str| TeamUpdateParams {
        workspaces: Some(false),
        ..team_change(team)
    };

    for change in [purpose("a"), workspaces("a")] {
        let refused = super::team::update_team(&store, &in_folder_b, change).unwrap_err();
        assert_eq!(
            refused.code,
            codes::PERMISSION_RUN_SCOPE,
            "{}",
            refused.message
        );
    }
    let a = store.get_team("a").unwrap().unwrap();
    assert!(a.purpose.is_empty() && a.workspaces, "{a:?}");
    assert!(super::team::update_team(&store, &in_folder_b, purpose("b")).is_ok());
    assert!(super::team::update_team(&store, &in_folder_b, workspaces("b")).is_ok());
    assert!(super::team::update_team(&store, &Principal::Owner, purpose("a")).is_ok());
    assert!(super::team::update_team(&store, &Principal::Owner, workspaces("a")).is_ok());
}

/// The room router matches a team's name without case, so two teams never share a name that differs only in case: a
/// run's rename of its own team to `A` would take the owner's `@team:a` lines (decision 0191, G-i). The owner is held
/// to the same rule; a team may still change the case of its own name.
#[test]
fn a_team_name_that_differs_from_another_only_in_case_is_refused() {
    let store = board();
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let rename = |team: &str, name: &str| TeamUpdateParams {
        name: Some(name.to_owned()),
        ..team_change(team)
    };
    let create = |name: &str| {
        super::team::create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: name.to_owned(),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
    };

    let by_run = super::team::update_team(&store, &in_folder_b, rename("b", "A")).unwrap_err();
    assert_eq!(by_run.code, codes::TEAM_NAME_IN_USE, "{}", by_run.message);
    let by_owner =
        super::team::update_team(&store, &Principal::Owner, rename("b", "A")).unwrap_err();
    assert_eq!(
        by_owner.code,
        codes::TEAM_NAME_IN_USE,
        "{}",
        by_owner.message
    );
    let created = create("A").unwrap_err();
    assert_eq!(created.code, codes::TEAM_NAME_IN_USE, "{}", created.message);
    assert_eq!(store.get_team("b").unwrap().unwrap().name, "b");
    assert_eq!(store.list_teams().unwrap().len(), 2);

    assert!(super::team::update_team(&store, &in_folder_b, rename("b", "B")).is_ok());
    assert!(create("c").is_ok());
}

/// The router strips quotes, dots and stars from the ends of its answer before it matches a team name without case, so
/// two names that read alike to it collide as well: `Alpha` beside `Alpha.`, and `` `Beta` `` beside `beta` (decision
/// 0191, G-i). A genuinely different name still goes on.
#[test]
fn a_team_name_the_router_would_read_as_another_is_refused() {
    let store = board();
    let in_folder_b = run("b-lead", "folder-b", "bot-teams", true);
    let create = |name: &str| {
        super::team::create_team(
            &store,
            &Principal::Owner,
            TeamCreateParams {
                name: name.to_owned(),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
    };
    let rename = |principal: &Principal, name: &str| {
        super::team::update_team(
            &store,
            principal,
            TeamUpdateParams {
                name: Some(name.to_owned()),
                ..team_change("b")
            },
        )
    };

    create("Alpha.").expect("the owner's team");
    let refused = rename(&in_folder_b, "Alpha").unwrap_err();
    assert_eq!(refused.code, codes::TEAM_NAME_IN_USE, "{}", refused.message);
    assert!(rename(&Principal::Owner, "beta").is_ok());
    let refused = create("`Beta`").unwrap_err();
    assert_eq!(refused.code, codes::TEAM_NAME_IN_USE, "{}", refused.message);
    assert!(create("Alphabet").is_ok());
    assert!(rename(&in_folder_b, "Gamma").is_ok());
}
