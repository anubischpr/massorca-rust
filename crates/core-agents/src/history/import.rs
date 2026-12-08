//! Read-only extraction of a vendor conversation log for import into a MassOrca workspace (decision 0246).
//!
//! Uses the same discovery (`find`) and bounded anti-symlink scanner (`scan_within`) as `history.show`; never
//! builds a file path from an id and never modifies vendor files.

use massorca_protocol::methods::history::Role;
use serde_json::Value;

use super::{
    Found, HistoryHome, Limits, MAX_MESSAGE_BYTES, antigravity, cut, find, non_empty_str, one_line,
    parse_id, reader,
};
use crate::log_files::{ScanEnd, scan_within};

/// One message turn read from a vendor log for import into MassOrca's chat journal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedTurn {
    pub role: Role,
    pub text: String,
    pub at_ms: Option<i64>,
}

/// Everything extracted read-only from one local vendor conversation log for `history.import`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedConversation {
    pub id: String,
    pub kind: String,
    pub home: String,
    pub agent_ref: String,
    pub title: Option<String>,
    pub project: Option<String>,
    pub started_at_ms: Option<i64>,
    pub updated_at_ms: Option<i64>,
    pub turns: Vec<ImportedTurn>,
    /// True for reference-only imports (such as Antigravity) that keep no copied chat journal.
    pub reference_only: bool,
    pub complete: bool,
}

/// Reads all bounded turns, metadata, and the vendor `agent_ref` of conversation `id` from `homes`, read-only.
/// Returns `None` when `id` is malformed, not discovered under `homes`, or unavailable on disk.
pub fn read_for_import(homes: &[HistoryHome], id: &str) -> Option<ImportedConversation> {
    read_for_import_within(homes, id, Limits::DEFAULT)
}

pub(crate) fn read_for_import_within(
    homes: &[HistoryHome],
    id: &str,
    limits: Limits,
) -> Option<ImportedConversation> {
    let (kind, label, session) = parse_id(id)?;
    if kind == antigravity::KIND {
        return antigravity::read_for_import_within(homes, label, session, limits);
    }
    let (found, _) = find(homes, Some(kind), limits.files);
    let log = found
        .into_iter()
        .find(|log| log.label == label && log.session == session)?;
    let reader = reader(kind)?;
    let mut budget = limits.bytes;
    let mut vendor_title: Option<String> = None;
    let mut prompt_title: Option<String> = None;
    let mut project: Option<String> = None;
    let mut started_at_ms: Option<i64> = None;
    let mut updated_at_ms: Option<i64> = None;
    let mut learned_ref: Option<String> = None;
    let mut turns = Vec::new();

    let end = scan_within(&log.path, "", &mut budget, |value| {
        if learned_ref.is_none() {
            learned_ref = extract_ref(kind, &value);
        }
        let line = reader.read_line(&value);
        if let Some(at) = line.at_ms {
            started_at_ms = Some(started_at_ms.map_or(at, |first| first.min(at)));
            updated_at_ms = Some(updated_at_ms.map_or(at, |last| last.max(at)));
        }
        if project.is_none() {
            project = line.project;
        }
        if let Some(title) = line.title {
            vendor_title = Some(one_line(&title));
        }
        let Some(turn) = line.turn else {
            return;
        };
        if prompt_title.is_none() && turn.role == Role::User {
            prompt_title = Some(one_line(&turn.text));
        }
        let (text, _) = cut(&turn.text, MAX_MESSAGE_BYTES);
        turns.push(ImportedTurn {
            role: turn.role,
            text,
            at_ms: line.at_ms,
        });
    });

    if end == ScanEnd::Unavailable {
        return None;
    }

    let agent_ref = learned_ref.unwrap_or_else(|| fallback_ref(&log));
    Some(ImportedConversation {
        id: format!("{}/{}/{}", log.kind, log.label, log.session),
        kind: log.kind,
        home: log.label,
        agent_ref,
        title: vendor_title.or(prompt_title),
        project,
        started_at_ms,
        updated_at_ms,
        turns,
        reference_only: false,
        complete: end == ScanEnd::Complete,
    })
}

fn extract_ref(kind: &str, value: &Value) -> Option<String> {
    match kind {
        "claude" => non_empty_str(value.get("sessionId")),
        "codex" if value.get("type").and_then(Value::as_str) == Some("session_meta") => {
            non_empty_str(value.get("payload").and_then(|p| p.get("id")))
        }
        _ => None,
    }
}

fn fallback_ref(log: &Found) -> String {
    if log.kind == "codex"
        && let Some(uuid) = codex_uuid_from_rollout(&log.session)
    {
        return uuid.to_owned();
    }
    log.session.clone()
}

/// Extracts the trailing 36-character UUID from `rollout-<timestamp>-<uuid>` when present.
fn codex_uuid_from_rollout(stem: &str) -> Option<&str> {
    if !stem.starts_with("rollout-") || stem.len() <= 37 {
        return None;
    }
    let candidate = &stem[stem.len() - 36..];
    let prefix = &stem[..stem.len() - 36];
    (prefix.ends_with('-') && uuid::Uuid::try_parse(candidate).is_ok()).then_some(candidate)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;
    use crate::history::tests::{SESSION, T0, T1, T2, home, reply, user, write_lines};

    #[test]
    fn reads_claude_turns_metadata_and_session_ref_without_touching_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root
            .path()
            .join("projects/-work-app")
            .join(format!("{SESSION}.jsonl"));
        write_lines(
            &path,
            &[
                user(T0, "First prompt", "/work/app"),
                reply(T1, "First reply"),
                json!({ "type": "summary", "summary": "Vendor title", "timestamp": T2 }),
            ],
        );
        let before = fs::read(&path).unwrap();
        let homes = [home("claude", "default", root.path())];

        let imported = read_for_import(&homes, &format!("claude/default/{SESSION}")).unwrap();

        assert_eq!(imported.kind, "claude");
        assert_eq!(imported.agent_ref, SESSION);
        assert_eq!(imported.title.as_deref(), Some("Vendor title"));
        assert_eq!(imported.project.as_deref(), Some("/work/app"));
        assert_eq!(imported.turns.len(), 2);
        assert_eq!(imported.turns[0].role, Role::User);
        assert_eq!(imported.turns[0].text, "First prompt");
        assert_eq!(imported.turns[1].role, Role::Assistant);
        assert_eq!(imported.turns[1].text, "First reply");
        assert!(imported.complete);
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn reads_codex_session_meta_id_as_agent_ref_and_skips_injected_context() {
        let root = tempfile::tempdir().unwrap();
        let rollout = "rollout-2026-11-27T10-00-00-0195c0de-0000-7000-8000-0000000000b1";
        let path = root
            .path()
            .join("sessions/2026/11/27")
            .join(format!("{rollout}.jsonl"));
        write_lines(
            &path,
            &[
                json!({
                    "timestamp": T0,
                    "type": "session_meta",
                    "payload": { "id": SESSION, "cwd": "/work/api" }
                }),
                json!({
                    "timestamp": T0,
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{ "type": "input_text", "text": "<environment_context>\n</environment_context>" }]
                    }
                }),
                json!({
                    "timestamp": T1,
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "user",
                        "content": [{ "type": "input_text", "text": "Fix retry" }]
                    }
                }),
                json!({
                    "timestamp": T2,
                    "type": "response_item",
                    "payload": {
                        "type": "message",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "Fixed." }]
                    }
                }),
            ],
        );
        let homes = [home("codex", "default", root.path())];

        let imported = read_for_import(&homes, &format!("codex/default/{rollout}")).unwrap();

        assert_eq!(imported.kind, "codex");
        assert_eq!(imported.agent_ref, SESSION);
        assert_eq!(imported.project.as_deref(), Some("/work/api"));
        assert_eq!(imported.title.as_deref(), Some("Fix retry"));
        assert_eq!(imported.turns.len(), 2);
        assert!(imported.complete);
    }

    #[test]
    fn codex_rollout_falls_back_to_trailing_uuid_when_session_meta_lacks_id() {
        let root = tempfile::tempdir().unwrap();
        let uuid = "0195c0de-0000-7000-8000-0000000000b1";
        let rollout = format!("rollout-2026-11-27T10-00-00-{uuid}");
        let path = root
            .path()
            .join("sessions/2026/11/27")
            .join(format!("{rollout}.jsonl"));
        write_lines(
            &path,
            &[json!({
                "timestamp": T1,
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{ "type": "input_text", "text": "Hello" }]
                }
            })],
        );
        let homes = [home("codex", "default", root.path())];

        let imported = read_for_import(&homes, &format!("codex/default/{rollout}")).unwrap();
        assert_eq!(imported.agent_ref, uuid);
    }

    #[test]
    fn import_rejects_malformed_ids_and_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let homes = [home("claude", "default", root.path())];
        assert_eq!(
            read_for_import(&homes, "claude/default/../../etc/passwd"),
            None
        );
        assert_eq!(read_for_import(&homes, "claude/default/missing"), None);
    }

    #[test]
    fn reads_antigravity_reference_without_copying_turns_or_touching_file() {
        let root = tempfile::tempdir().unwrap();
        let agy_dir = root.path().join(".gemini").join("antigravity-cli");
        let path = agy_dir.join("history.jsonl");
        let bare_conv = "b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e";
        write_lines(
            &path,
            &[
                json!({
                    "conversationId": SESSION,
                    "workspace": "/work/agy",
                    "timestamp": 1_700_000_000_000_i64,
                    "display": "Initial prompt"
                }),
                json!({
                    "conversationId": SESSION,
                    "workspace": "/work/agy",
                    "timestamp": 1_700_000_050_000_i64,
                    "display": "Follow up"
                }),
                json!({
                    "conversationId": bare_conv,
                    "workspace": "/work/bare",
                    "timestamp": 1_700_000_060_000_i64
                }),
            ],
        );
        let before = fs::read(&path).unwrap();
        let homes = [home("antigravity", "default", &agy_dir)];

        let imported = read_for_import(&homes, &format!("antigravity/default/{SESSION}")).unwrap();
        assert_eq!(imported.kind, "antigravity");
        assert_eq!(imported.agent_ref, SESSION);
        assert_eq!(imported.title.as_deref(), Some("Initial prompt"));
        assert_eq!(imported.project.as_deref(), Some("/work/agy"));
        assert_eq!(imported.started_at_ms, Some(1_700_000_000_000));
        assert_eq!(imported.updated_at_ms, Some(1_700_000_050_000));
        assert!(imported.turns.is_empty());
        assert!(imported.reference_only);
        assert!(imported.complete);

        let bare = read_for_import(&homes, &format!("antigravity/default/{bare_conv}")).unwrap();
        assert_eq!(bare.agent_ref, bare_conv);
        assert_eq!(bare.title, None);
        assert_eq!(bare.project.as_deref(), Some("/work/bare"));
        assert!(bare.turns.is_empty());
        assert!(bare.reference_only);

        assert_eq!(fs::read(&path).unwrap(), before);
    }
}
