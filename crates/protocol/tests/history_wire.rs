//! The wire shape of the local history methods (decision 0157): absent optional fields stay absent, and a role this client
//! does not know decodes as `unknown` rather than failing the whole answer.

use massorca_protocol::methods::history::{
    Conversation, HistoryList, HistoryListParams, HistoryShowParams, Message, Role,
};
use serde_json::{from_value, json, to_value};

fn conversation(title: Option<&str>) -> Conversation {
    Conversation {
        id: "claude/default/s1".to_owned(),
        kind: "claude".to_owned(),
        home: "default".to_owned(),
        title: title.map(str::to_owned),
        project: None,
        started_at_ms: None,
        updated_at_ms: Some(1_767_616_200_000),
        message_count: 2,
    }
}

#[test]
fn absent_optional_fields_are_left_out_of_the_answer() {
    let value = to_value(conversation(None)).unwrap();

    assert_eq!(
        value,
        json!({
            "id": "claude/default/s1",
            "kind": "claude",
            "home": "default",
            "updated_at_ms": 1_767_616_200_000_i64,
            "message_count": 2
        })
    );
}

#[test]
fn a_list_without_a_truncation_says_nothing_about_it() {
    let list = HistoryList {
        conversations: vec![conversation(Some("Add a login page"))],
        truncated: false,
    };

    let value = to_value(&list).unwrap();

    assert!(value.get("truncated").is_none(), "{value}");
    assert_eq!(value["conversations"][0]["title"], "Add a login page");
}

#[test]
fn params_without_fields_decode_and_an_empty_selection_encodes_as_an_empty_object() {
    let list: HistoryListParams = from_value(json!({})).unwrap();
    assert_eq!(list, HistoryListParams::default());
    assert_eq!(to_value(&list).unwrap(), json!({}));

    let show: HistoryShowParams = from_value(json!({ "id": "claude/default/s1" })).unwrap();
    assert_eq!(show.offset, None);
    assert_eq!(show.limit, None);
}

#[test]
fn a_role_this_client_does_not_know_decodes_as_unknown() {
    let message: Message =
        from_value(json!({ "role": "tool", "text": "x", "truncated": false })).unwrap();

    assert_eq!(message.role, Role::Unknown);
    assert_eq!(to_value(Role::Assistant).unwrap(), json!("assistant"));
}
