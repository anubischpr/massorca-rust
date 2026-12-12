//! How an Antigravity ACP chat run starts: launch arguments, `initialize`, `session/new` or `session/resume`, and
//! `session/prompt` payloads.

use serde_json::{Map, Value, json};

use super::line_of;
use crate::chat::adapter::PromptImage;

/// The subcommand that starts Antigravity's ACP stdio server.
pub const ACP_ARG: &str = "acp";

/// The permission mode and session options extracted from the kind's launch plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SessionPlan {
    /// Existing conversation id to resume (`session/resume`); a new session starts without one.
    pub resume: Option<String>,
    pub mode: Option<String>,
    /// Whether bypass permission mode was requested at launch (`--dangerously-skip-permissions` or `always-proceed`).
    pub bypass: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub instructions: Option<String>,
}

/// Converts `planned` launch arguments into `agy acp` flags plus a [`SessionPlan`] applied over JSON-RPC.
pub(super) fn plan(planned: Vec<String>) -> (Vec<String>, SessionPlan) {
    let mut args = vec![ACP_ARG.to_owned()];
    let mut session = SessionPlan::default();
    let mut tokens = planned.into_iter();
    while let Some(token) = tokens.next() {
        let (name, inline) = match token.split_once('=') {
            Some((name, value)) if name.starts_with("--") => {
                (name.to_owned(), Some(value.to_owned()))
            }
            _ => (token.clone(), None),
        };
        let mut value = || inline.clone().or_else(|| tokens.next());
        match name.as_str() {
            "--conversation" | "--resume" | "-r" if session.resume.is_none() => {
                session.resume = value();
            }
            "--mode" => {
                let mode = value();
                if mode.as_deref() == Some("always-proceed") {
                    session.bypass = true;
                }
                session.mode = mode;
            }
            "--dangerously-skip-permissions" => {
                session.bypass = true;
                session.mode = Some("always-proceed".to_owned());
                args.push(name);
            }
            "--model" => session.model = value(),
            "--effort" => session.effort = value(),
            "--instructions" | "--append-system-prompt" => session.instructions = value(),
            "--sandbox" => args.push(name),
            "--add-dir" | "--agent" | "--app-data-dir" | "--app_data_dir" => {
                if let Some(val) = value() {
                    args.push(name);
                    args.push(val);
                }
            }
            _ => {}
        }
    }
    (args, session)
}

/// A JSON-RPC 2.0 request line.
pub(super) fn request(id: u64, method: &str, params: Value) -> Vec<u8> {
    line_of(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
}

/// A JSON-RPC 2.0 notification line.
pub(super) fn notification(method: &str, params: Value) -> Vec<u8> {
    line_of(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
}

/// The ACP `initialize` parameters.
pub(super) fn initialize_params() -> Value {
    json!({
        "protocolVersion": 1,
        "clientInfo": {
            "name": "massorca",
            "title": "MassOrca",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "clientCapabilities": {}
    })
}

/// The ACP method and parameters that open or resume a session.
pub(super) fn open_session(plan: &SessionPlan) -> (&'static str, Value) {
    let mut params = Map::new();
    params.insert("cwd".to_owned(), json!("."));
    params.insert("mcpServers".to_owned(), json!([]));
    match &plan.resume {
        Some(session_id) => {
            params.insert("sessionId".to_owned(), json!(session_id));
            ("session/resume", Value::Object(params))
        }
        None => ("session/new", Value::Object(params)),
    }
}

/// The ACP `session/prompt` parameters for `text` and optional `images`.
pub(super) fn prompt_params(session_id: &str, text: &str, images: &[PromptImage]) -> Value {
    let mut blocks = Vec::with_capacity(images.len() + 1);
    if !text.is_empty() || images.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    for image in images {
        blocks.push(json!({
            "type": "image",
            "data": image.data,
            "mimeType": image.media_type,
        }));
    }
    json!({
        "sessionId": session_id,
        "prompt": blocks,
    })
}
