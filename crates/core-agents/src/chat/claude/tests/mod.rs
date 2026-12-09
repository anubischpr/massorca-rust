//! Frame translation of the Claude adapter, from hand-written frames in the documented shapes (no recorded conversation).

mod approvals;
mod messages;
mod tools;
mod turns;

use massorca_protocol::methods::chat::{ChatItemBody, MessageState, NoticeLevel};
use serde_json::{Value, json};

use super::ClaudeAdapter;
use crate::chat::adapter::{ChatAdapter, JournalOp, PromptImage};

pub(super) fn adapter() -> ClaudeAdapter {
    ClaudeAdapter::new()
}

pub(super) fn frame(value: Value) -> String {
    value.to_string()
}

pub(super) fn line(bytes: &[u8]) -> Value {
    let text = std::str::from_utf8(bytes).expect("UTF-8");
    let body = text.strip_suffix('\n').expect("one line");
    assert!(!body.contains('\n'), "{text:?}");
    serde_json::from_str(body).expect("JSON")
}

pub(super) fn add(key: &str, parent: Option<&str>, body: ChatItemBody) -> JournalOp {
    JournalOp::Add {
        key: Some(key.to_owned()),
        parent: parent.map(str::to_owned),
        body,
    }
}

pub(super) fn running_text(text: &str) -> ChatItemBody {
    ChatItemBody::AssistantMessage {
        text: text.to_owned(),
        state: MessageState::Running,
    }
}

pub(super) fn stream(event: Value) -> String {
    frame(
        json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null, "session_id": "s-1" }),
    )
}

pub(super) fn assistant(id: &str, parent: Option<&str>, content: Value) -> String {
    frame(json!({
        "type": "assistant",
        "message": { "id": id, "role": "assistant", "content": content },
        "parent_tool_use_id": parent,
        "session_id": "s-1"
    }))
}

pub(super) fn tool_result(
    id: &str,
    content: Value,
    is_error: bool,
    extra: Option<Value>,
) -> String {
    let mut value = json!({
        "type": "user",
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": id, "content": content, "is_error": is_error }
        ]},
        "parent_tool_use_id": null,
        "session_id": "s-1"
    });
    if let Some(extra) = extra {
        value["tool_use_result"] = extra;
    }
    frame(value)
}

pub(super) fn notice_level(ops: &[JournalOp]) -> Vec<NoticeLevel> {
    ops.iter()
        .filter_map(|op| match op {
            JournalOp::Add {
                body: ChatItemBody::Notice { level, .. },
                ..
            } => Some(*level),
            _ => None,
        })
        .collect()
}

#[test]
fn the_launch_adds_the_stream_json_flags_before_the_kinds_arguments() {
    let args = adapter().launch_args(vec!["--session-id".to_owned(), "r-1".to_owned()]);
    assert_eq!(
        args,
        [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--session-id",
            "r-1"
        ]
    );
}

#[test]
fn a_prompt_is_one_stream_json_user_message() {
    let bytes = adapter().encode_prompt("fix \"it\"\nplease");
    assert_eq!(
        line(&bytes),
        json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": "fix \"it\"\nplease" }] },
            "parent_tool_use_id": null,
            "session_id": ""
        })
    );
}

#[test]
fn an_image_prompt_is_one_user_message_with_the_text_then_one_image_block_each() {
    let images = [PromptImage {
        media_type: "image/png",
        data: "Zm9vYmFy".to_owned(),
    }];
    let bytes = adapter()
        .encode_prompt_with_images("look", &images)
        .expect("claude takes images");
    assert_eq!(
        line(&bytes),
        json!({
            "type": "user",
            "message": { "role": "user", "content": [
                { "type": "text", "text": "look" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "Zm9vYmFy" } }
            ] },
            "parent_tool_use_id": null,
            "session_id": ""
        })
    );
    let only_images = adapter()
        .encode_prompt_with_images("", &images)
        .expect("claude takes images");
    assert_eq!(
        line(&only_images)["message"]["content"],
        json!([{ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "Zm9vYmFy" } }]),
        "no text block for an empty text"
    );
}

#[test]
fn for_cli_controls_allow_dangerously_skip_permissions_and_live_bypass_switch() {
    let args_with_allow = ClaudeAdapter::for_cli(true).launch_args(vec![
        "--permission-mode".to_owned(),
        "auto".to_owned(),
        "--session-id".to_owned(),
        "r-1".to_owned(),
    ]);
    assert!(
        args_with_allow
            .iter()
            .any(|arg| arg == "--allow-dangerously-skip-permissions"),
        "expected --allow-dangerously-skip-permissions in {args_with_allow:?}"
    );
    assert!(
        args_with_allow
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "auto"]),
        "initial safe --permission-mode must remain preserved: {args_with_allow:?}"
    );

    let args_already_bypass = ClaudeAdapter::for_cli(true).launch_args(vec![
        "--dangerously-skip-permissions".to_owned(),
        "--session-id".to_owned(),
        "r-2".to_owned(),
    ]);
    assert_eq!(
        args_already_bypass
            .iter()
            .filter(|arg| arg.as_str() == "--allow-dangerously-skip-permissions")
            .count(),
        0,
        "do not add --allow-dangerously-skip-permissions when launching directly in bypass"
    );

    let args_without_allow = ClaudeAdapter::for_cli(false)
        .launch_args(vec!["--permission-mode".to_owned(), "auto".to_owned()]);
    assert!(
        !args_without_allow
            .iter()
            .any(|arg| arg == "--allow-dangerously-skip-permissions"),
        "older CLIs without --allow-dangerously-skip-permissions must not receive it: {args_without_allow:?}"
    );

    let bypass_decl = crate::kind::PermissionModeDecl {
        id: "bypassPermissions".to_owned(),
        label: "Bypass".to_owned(),
        description: None,
        args: vec![
            "--permission-mode".to_owned(),
            "bypassPermissions".to_owned(),
        ],
        launch_values: Vec::new(),
        live_switch: None,
        bypass: true,
        may_fall_back: false,
        icon: None,
        tone: None,
        selectable: true,
    };
    let plan_decl = crate::kind::PermissionModeDecl {
        id: "plan".to_owned(),
        label: "Plan".to_owned(),
        description: None,
        args: vec!["--permission-mode".to_owned(), "plan".to_owned()],
        launch_values: Vec::new(),
        live_switch: None,
        bypass: false,
        may_fall_back: false,
        icon: None,
        tone: None,
        selectable: true,
    };
    assert!(ClaudeAdapter::for_cli(true).can_switch_mode_live(&bypass_decl));
    assert!(!ClaudeAdapter::for_cli(false).can_switch_mode_live(&bypass_decl));
    assert!(ClaudeAdapter::for_cli(false).can_switch_mode_live(&plan_decl));
}
