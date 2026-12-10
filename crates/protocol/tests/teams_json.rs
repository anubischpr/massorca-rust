//! Wire shapes of the team methods: the team, bot and project documents, the memory lines, the defaults of the params,
//! and the Board.

use massorca_protocol::methods::projects::ProjectKind;
use massorca_protocol::methods::tasks::{CardState, Column};
use massorca_protocol::methods::teams::{
    Board, BoardCard, BoardColumn, BoardParams, Bot, BotUpdateParams, CodeSource, MemorySource,
    MissionTask, MissionTaskQueueState, Team, TeamAccess, TeamCharacter, TeamCreateParams,
    TeamDelegateParams, TeamMemoryAddParams, TeamMemoryLine, TeamProject, TeamProjectAddParams,
    TeamProjectShowParams, TeamProjectUpdateParams, TeamSwarmEscalateParams,
};
use serde_json::{Value, json};

#[test]
fn create_params_take_only_the_name_and_leave_the_rest_unset() {
    let params: TeamCreateParams = serde_json::from_value(json!({ "name": "alpha" })).unwrap();

    assert_eq!(params.name, "alpha");
    assert_eq!(
        (
            params.purpose,
            params.character,
            params.access,
            params.workspaces
        ),
        (None, None, None, None)
    );
}

#[test]
fn a_team_names_its_character_and_access_in_snake_case() {
    let team = Team {
        id: "t1".to_owned(),
        name: "alpha".to_owned(),
        purpose: String::new(),
        character: TeamCharacter::Triangle,
        access: TeamAccess::Full,
        workspaces: false,
        created_at_ms: 1,
    };

    assert_eq!(
        serde_json::to_value(&team).unwrap(),
        json!({
            "id": "t1",
            "name": "alpha",
            "purpose": "",
            "character": "triangle",
            "access": "full",
            "workspaces": false,
            "created_at_ms": 1
        })
    );
}

#[test]
fn an_unset_bot_model_is_left_out_of_the_document() {
    let bot = Bot {
        id: "b1".to_owned(),
        team_id: "t1".to_owned(),
        name: "mara".to_owned(),
        job: "Writes the parser".to_owned(),
        kind: "claude".to_owned(),
        model: None,
        effort: Some("high".to_owned()),
        lead: true,
        created_at_ms: 2,
        skills: Vec::new(),
        character: TeamCharacter::Triangle,
    };

    assert_eq!(
        serde_json::to_value(&bot).unwrap(),
        json!({
            "id": "b1",
            "team_id": "t1",
            "name": "mara",
            "job": "Writes the parser",
            "kind": "claude",
            "effort": "high",
            "lead": true,
            "created_at_ms": 2,
            "character": "triangle"
        })
    );
}

#[test]
fn a_board_lists_four_columns_in_order_and_each_card_names_its_bot_and_time() {
    let board = Board {
        team_id: "t1".to_owned(),
        project_id: None,
        columns: Column::ALL
            .iter()
            .map(|&column| BoardColumn {
                column,
                cards: Vec::new(),
            })
            .collect(),
    };
    let value = serde_json::to_value(&board).unwrap();
    let columns: Vec<&Value> = value["columns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|column| &column["column"])
        .collect();
    assert_eq!(
        columns,
        [
            &json!("open"),
            &json!("running"),
            &json!("waiting"),
            &json!("done")
        ]
    );

    let card = BoardCard {
        id: "k1".to_owned(),
        title: "parse".to_owned(),
        team_id: None,
        team_name: None,
        bot_id: Some("b1".to_owned()),
        bot: Some("mara".to_owned()),
        state: CardState::Working,
        last_known: false,
        error: None,
        error_code: None,
        session_id: None,
        workspace_id: None,
        branch: None,
        at_ms: 9,
    };
    assert_eq!(
        serde_json::to_value(&card).unwrap(),
        json!({
            "id": "k1",
            "title": "parse",
            "bot_id": "b1",
            "bot": "mara",
            "state": "working",
            "at_ms": 9
        })
    );
}

#[test]
fn the_project_of_a_board_is_optional() {
    let board: BoardParams = serde_json::from_value(json!({ "team": "alpha" })).unwrap();

    assert_eq!(board.project, None);
}

#[test]
fn a_memory_line_leaves_out_its_bot_and_task_when_they_are_unset() {
    let line = TeamMemoryLine {
        id: "line-1".to_owned(),
        team_id: "alpha".to_owned(),
        bot_id: None,
        text: "Keep it small.".to_owned(),
        source: MemorySource::Person,
        task_id: None,
        created_at_ms: 1_700_000_000_000,
    };

    let document = serde_json::to_value(&line).unwrap();

    assert_eq!(
        document,
        json!({
            "id": "line-1",
            "team_id": "alpha",
            "text": "Keep it small.",
            "source": "person",
            "created_at_ms": 1_700_000_000_000_i64
        })
    );
}

#[test]
fn a_memory_line_of_a_task_names_its_bot_and_task_and_a_newer_source_stays_unknown() {
    let line: TeamMemoryLine = serde_json::from_value(json!({
        "id": "line-2",
        "team_id": "alpha",
        "bot_id": "bot-1",
        "text": "Use the 2024 parser.",
        "source": "task",
        "task_id": "task-1",
        "created_at_ms": 5
    }))
    .unwrap();
    assert_eq!(line.source, MemorySource::Task);
    assert_eq!(line.bot_id.as_deref(), Some("bot-1"));
    assert_eq!(line.task_id.as_deref(), Some("task-1"));

    let newer: TeamMemoryLine = serde_json::from_value(json!({
        "id": "line-3",
        "team_id": "alpha",
        "text": "Written by a newer build.",
        "source": "webhook",
        "created_at_ms": 6
    }))
    .unwrap();
    assert_eq!(newer.source, MemorySource::Unknown);
}

#[test]
fn the_memory_add_params_take_the_team_and_text_and_leave_the_scope_unset() {
    let params: TeamMemoryAddParams =
        serde_json::from_value(json!({ "team": "alpha", "text": "Keep it small." })).unwrap();

    assert_eq!(params.bot, None);
    assert_eq!(params.task, None);
}

fn project(source: Option<(&str, &str, ProjectKind)>) -> TeamProject {
    let (source_project, source_project_name, source_kind) = match source {
        Some((id, name, kind)) => (Some(id.to_owned()), Some(name.to_owned()), Some(kind)),
        None => (None, None, None),
    };
    TeamProject {
        id: "p1".to_owned(),
        team_id: "t1".to_owned(),
        owner_team_id: String::new(),
        linked_team_ids: Vec::new(),
        archived: false,
        name: "parser".to_owned(),
        goal: String::new(),
        brief: String::new(),
        created_at_ms: 3,
        source_project,
        source_project_name,
        source_kind,
        code_source: None,
    }
}

#[test]
fn an_unset_source_project_is_left_out_of_a_team_project_document() {
    assert_eq!(
        serde_json::to_value(project(None)).unwrap(),
        json!({
            "id": "p1",
            "team_id": "t1",
            "name": "parser",
            "goal": "",
            "brief": "",
            "created_at_ms": 3
        })
    );
}

#[test]
fn a_linked_team_project_names_its_source_project_and_its_kind() {
    assert_eq!(
        serde_json::to_value(project(Some(("w1", "notes", ProjectKind::Folder)))).unwrap(),
        json!({
            "id": "p1",
            "team_id": "t1",
            "name": "parser",
            "goal": "",
            "brief": "",
            "created_at_ms": 3,
            "source_project": "w1",
            "source_project_name": "notes",
            "source_kind": "folder"
        })
    );
}

#[test]
fn an_older_team_project_document_decodes_without_a_source_project() {
    let older: TeamProject = serde_json::from_value(json!({
        "id": "p1",
        "team_id": "t1",
        "name": "parser",
        "goal": "",
        "brief": "",
        "created_at_ms": 3
    }))
    .unwrap();

    assert_eq!(older, project(None));
}

#[test]
fn unset_source_project_params_are_left_out_and_an_empty_one_is_kept_for_clearing() {
    let add = TeamProjectAddParams {
        team: "alpha".to_owned(),
        name: "parser".to_owned(),
        goal: None,
        brief: None,
        source_project: None,
        code_source: None,
    };
    assert_eq!(
        serde_json::to_value(&add).unwrap(),
        json!({ "team": "alpha", "name": "parser" })
    );

    let untouched: TeamProjectUpdateParams =
        serde_json::from_value(json!({ "team": "alpha", "project": "parser" })).unwrap();
    assert_eq!(untouched.source_project, None);

    let cleared: TeamProjectUpdateParams = serde_json::from_value(
        json!({ "team": "alpha", "project": "parser", "source_project": "" }),
    )
    .unwrap();
    assert_eq!(cleared.source_project, Some(String::new()));
}

#[test]
fn a_cleared_code_source_is_sent_as_none_and_read_back() {
    let clear = TeamProjectUpdateParams {
        team: "alpha".to_owned(),
        project: "parser".to_owned(),
        name: None,
        goal: None,
        brief: None,
        source_project: None,
        code_source: Some(CodeSource::None),
    };
    assert_eq!(
        serde_json::to_value(&clear).unwrap(),
        json!({ "team": "alpha", "project": "parser", "code_source": "none" })
    );

    let read: TeamProjectUpdateParams = serde_json::from_value(
        json!({ "team": "alpha", "project": "parser", "code_source": "none" }),
    )
    .unwrap();
    assert_eq!(read.code_source, Some(CodeSource::None));
    assert_eq!(CodeSource::None.label(), "None");
}

#[test]
fn project_show_names_its_team_and_project_under_team_project_show() {
    assert_eq!(
        massorca_protocol::methods::teams::PROJECT_SHOW,
        "team.project_show"
    );
    let params = TeamProjectShowParams {
        team: "alpha".to_owned(),
        project: "parser".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&params).unwrap(),
        json!({ "team": "alpha", "project": "parser" })
    );
}

#[test]
fn a_bots_skills_are_sent_in_order_and_an_older_document_without_them_reads_as_none() {
    let old: Bot = serde_json::from_value(json!({
        "id": "b1",
        "team_id": "t1",
        "name": "mara",
        "job": "Writes the parser",
        "kind": "claude",
        "lead": false,
        "created_at_ms": 2
    }))
    .unwrap();
    assert!(old.skills.is_empty());
    assert_eq!(old.character, TeamCharacter::Triangle);

    let bot = Bot {
        skills: vec!["review".to_owned(), "release-notes".to_owned()],
        character: TeamCharacter::Blob,
        ..old
    };
    let encoded = serde_json::to_value(&bot).unwrap();
    assert_eq!(encoded["skills"], json!(["review", "release-notes"]));
    assert_eq!(encoded["character"], json!("blob"));
}

#[test]
fn legacy_star_character_deserializes_as_blob() {
    let decoded: TeamCharacter = serde_json::from_value(json!("star")).unwrap();
    assert_eq!(decoded, TeamCharacter::Blob);
}

#[test]
fn a_bot_update_sends_skills_only_when_given_and_an_empty_list_to_clear_them() {
    let update = |skills: Option<Vec<String>>| BotUpdateParams {
        team: "alpha".to_owned(),
        bot: "mara".to_owned(),
        name: None,
        job: None,
        kind: None,
        model: None,
        effort: None,
        lead: None,
        skills,
        character: None,
    };
    assert!(
        serde_json::to_value(update(None))
            .unwrap()
            .get("skills")
            .is_none()
    );
    assert_eq!(
        serde_json::to_value(update(Some(Vec::new()))).unwrap()["skills"],
        json!([])
    );
}

fn delegate(read_only: bool) -> TeamDelegateParams {
    TeamDelegateParams {
        bot: Some("Mara".to_owned()),
        text: "Parse the headers".to_owned(),
        team: None,
        read_only,
        session: Some("session-1".to_owned()),
        agent_token: Some("secret-token".to_owned()),
        request_id: None,
        auto: false,
    }
}

#[test]
fn a_delegation_sends_read_only_only_when_it_is_set() {
    let writing = serde_json::to_value(delegate(false)).unwrap();
    assert!(writing.get("read_only").is_none());
    assert!(writing.get("auto").is_none());
    assert!(writing.get("team").is_none());
    assert_eq!(
        serde_json::to_value(delegate(true)).unwrap()["read_only"],
        json!(true)
    );
}

#[test]
fn a_delegation_auto_roundtrips_and_omits_when_false() {
    let auto_params = TeamDelegateParams {
        bot: None,
        auto: true,
        ..delegate(false)
    };
    let encoded = serde_json::to_value(&auto_params).unwrap();
    assert_eq!(encoded["auto"], json!(true));
    let decoded: TeamDelegateParams = serde_json::from_value(encoded).unwrap();
    assert!(decoded.auto);

    let legacy: TeamDelegateParams = serde_json::from_value(json!({
        "text": "Parse the headers"
    }))
    .unwrap();
    assert!(!legacy.auto);
}

#[test]
fn a_delegation_debug_shows_neither_its_text_nor_its_token() {
    let shown = format!("{:?}", delegate(false));
    assert!(!shown.contains("Parse the headers"));
    assert!(!shown.contains("secret-token"));
    assert!(shown.contains("Mara"));
}

#[test]
fn swarm_character_wire_keys_match_electron_contract_and_alias_star() {
    use massorca_protocol::methods::teams::SwarmCharacter;
    let encoded = serde_json::to_value(SwarmCharacter::ALL).unwrap();
    assert_eq!(
        encoded,
        json!(["square", "circle", "triangle", "hexagon", "diamond", "blob"])
    );
    let legacy_star: SwarmCharacter = serde_json::from_value(json!("star")).unwrap();
    assert_eq!(legacy_star, SwarmCharacter::Blob);
    let unknown: SwarmCharacter = serde_json::from_value(json!("octagon")).unwrap();
    assert_eq!(unknown, SwarmCharacter::Unknown);
}

#[test]
fn swarm_escalate_debug_redacts_text_and_token() {
    let params = TeamSwarmEscalateParams {
        text: "Sensitive escalation prompt".to_owned(),
        session: Some("sess-1".to_owned()),
        agent_token: Some("secret-tok".to_owned()),
        request_id: Some("req-1".to_owned()),
    };
    let shown = format!("{params:?}");
    assert!(!shown.contains("Sensitive escalation prompt"));
    assert!(!shown.contains("secret-tok"));
    assert!(shown.contains("sess-1"));
}

#[test]
fn team_project_linked_teams_and_archived_roundtrip_with_legacy_defaults() {
    use massorca_protocol::methods::teams::{
        PROJECT_ARCHIVE, PROJECT_LINK_TEAM, PROJECT_UNLINK_TEAM, TeamProjectArchiveParams,
        TeamProjectLinkParams,
    };

    assert_eq!(PROJECT_LINK_TEAM, "team.project_link_team");
    assert_eq!(PROJECT_UNLINK_TEAM, "team.project_unlink_team");
    assert_eq!(PROJECT_ARCHIVE, "team.project_archive");

    let legacy: TeamProject = serde_json::from_value(json!({
        "id": "p1",
        "team_id": "t1",
        "name": "parser",
        "goal": "",
        "brief": "",
        "created_at_ms": 3
    }))
    .unwrap();
    assert_eq!(legacy.owner_team_id, "");
    assert!(legacy.linked_team_ids.is_empty());
    assert!(!legacy.archived);

    let full = TeamProject {
        owner_team_id: "t1".to_owned(),
        linked_team_ids: vec!["t2".to_owned()],
        archived: true,
        ..project(None)
    };
    let encoded = serde_json::to_value(&full).unwrap();
    assert_eq!(encoded["owner_team_id"], "t1");
    assert_eq!(encoded["linked_team_ids"], json!(["t2"]));
    assert_eq!(encoded["archived"], true);

    let link: TeamProjectLinkParams = serde_json::from_value(json!({
        "team": "t1",
        "project": "p1",
        "target_team": "t2"
    }))
    .unwrap();
    assert_eq!(link.target_team, "t2");

    let arch: TeamProjectArchiveParams = serde_json::from_value(json!({
        "team": "t1",
        "project": "p1",
        "archived": true
    }))
    .unwrap();
    assert!(arch.archived);
}

#[test]
fn board_card_and_mission_task_roundtrip_optional_session_id() {
    let card = BoardCard {
        id: "k1".to_owned(),
        title: "parse".to_owned(),
        team_id: Some("t-eng".to_owned()),
        team_name: Some("Engineering".to_owned()),
        bot_id: None,
        bot: None,
        state: CardState::Working,
        last_known: false,
        error: None,
        error_code: None,
        session_id: Some("sess-card-1".to_owned()),
        workspace_id: None,
        branch: None,
        at_ms: 9,
    };
    let encoded_card = serde_json::to_value(&card).unwrap();
    assert_eq!(encoded_card["team_id"], json!("t-eng"));
    assert_eq!(encoded_card["team_name"], json!("Engineering"));
    assert_eq!(encoded_card["session_id"], json!("sess-card-1"));
    let decoded_card: BoardCard = serde_json::from_value(encoded_card).unwrap();
    assert_eq!(decoded_card.team_id.as_deref(), Some("t-eng"));
    assert_eq!(decoded_card.team_name.as_deref(), Some("Engineering"));
    assert_eq!(decoded_card.session_id.as_deref(), Some("sess-card-1"));

    let legacy_card: BoardCard = serde_json::from_value(json!({
        "id": "k1",
        "title": "parse",
        "state": "working",
        "at_ms": 9
    }))
    .unwrap();
    assert_eq!(legacy_card.team_id, None);
    assert_eq!(legacy_card.team_name, None);
    assert_eq!(legacy_card.session_id, None);

    let mt = MissionTask {
        id: "mt1".to_owned(),
        mission_id: "m1".to_owned(),
        team_id: "t1".to_owned(),
        task_id: Some("k1".to_owned()),
        bot_id: None,
        bot_name: None,
        worker_id: None,
        worker_name: None,
        worker_character: None,
        session_id: Some("sess-mt-1".to_owned()),
        role: "Implementer".to_owned(),
        brief: "Fix bug".to_owned(),
        read_only: false,
        queue_state: MissionTaskQueueState::Running,
        queue_position: 1,
        workspace_id: None,
        branch: None,
        bring_back: None,
        created_at_ms: 1,
        updated_at_ms: 1,
    };
    let encoded_mt = serde_json::to_value(&mt).unwrap();
    assert_eq!(encoded_mt["session_id"], json!("sess-mt-1"));
    let decoded_mt: MissionTask = serde_json::from_value(encoded_mt).unwrap();
    assert_eq!(decoded_mt.session_id.as_deref(), Some("sess-mt-1"));

    let mt_none = MissionTask {
        session_id: None,
        ..mt
    };
    assert!(
        serde_json::to_value(&mt_none)
            .unwrap()
            .get("session_id")
            .is_none()
    );
}
