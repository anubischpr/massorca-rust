//! How a Gentle Shell RPC chat run starts: launcher passthrough args, environment, and Pi RPC commands.

use serde_json::{Value, json};

use super::line_of;
use crate::chat::adapter::PromptImage;

/// The interactive host marker Gentle Pi requires for `/gentle:mode` and dialogs in `--mode rpc`.
pub const INTERACTIVE_HOST_ENV: &str = "GENTLE_SHELL_INTERACTIVE_HOST";

/// Converts `planned` launcher/pi arguments into `gentle-shell -- --mode rpc ...` passthrough flags.
pub(super) fn launch_args(planned: Vec<String>) -> Vec<String> {
    let mut args = vec!["--".to_owned(), "--mode".to_owned(), "rpc".to_owned()];
    for arg in planned {
        if arg != "--" {
            args.push(arg);
        }
    }
    args
}

/// Environment variables required by Gentle Shell in RPC chat mode.
pub(super) fn launch_env() -> Vec<(String, String)> {
    vec![(INTERACTIVE_HOST_ENV.to_owned(), "1".to_owned())]
}

/// Pi RPC `get_state` command to read the session id (`session_ref`).
pub(super) fn get_state_command(id: &str) -> Vec<u8> {
    line_of(&json!({ "id": id, "type": "get_state" }))
}

/// Pi RPC `prompt` command for `text` and optional `images`.
pub(super) fn prompt_command(
    id: &str,
    text: &str,
    images: &[PromptImage],
    streaming: bool,
) -> Vec<u8> {
    let mut payload = json!({
        "id": id,
        "type": "prompt",
        "message": text,
    });
    if !images.is_empty() {
        let encoded: Vec<Value> = images
            .iter()
            .map(|image| {
                json!({
                    "type": "image",
                    "data": image.data,
                    "mimeType": image.media_type,
                })
            })
            .collect();
        payload["images"] = Value::Array(encoded);
    }
    if streaming {
        payload["streamingBehavior"] = json!("followUp");
    }
    line_of(&payload)
}

/// Pi RPC extension command switching the live permission mode via `/gentle:mode <mode>`.
pub(super) fn mode_command(id: &str, mode_id: &str) -> Vec<u8> {
    line_of(&json!({
        "id": id,
        "type": "prompt",
        "message": format!("/gentle:mode {mode_id}"),
    }))
}

/// Pi RPC `abort` command interrupting the running operation.
pub(super) fn abort_command(id: &str) -> Vec<u8> {
    line_of(&json!({ "id": id, "type": "abort" }))
}
