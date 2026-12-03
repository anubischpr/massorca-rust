//! The conversation a terminal run names in its kind's history file (decision 0054, amended). An agent that reports no
//! hook, such as Antigravity, leaves its conversation in a JSON-lines history under the user's home. When a terminal run
//! ends without a ref, the service reads that file, read-only and bounded, and stores the first record of the run's folder
//! at or after the session was created, through the set-once store write that chat runs use (decision 0173).

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use massorca_core_store::AgentSessionRow;

use super::{Agents, LiveRuns};
use crate::credentials::is_link;
use crate::kind::{HistoryRefDecl, KindDecl};
use crate::{paths, resume_state};

/// The newest bytes of a history file that are read. A larger file is read from its end, and a run whose start the read
/// does not reach is not learned (see [`conversation_in`]).
const MAX_HISTORY_BYTES: u64 = 4 * 1024 * 1024;

impl Agents {
    /// Learns the ref of a terminal run that ended without one, from its kind's history file (decision 0054, amended).
    /// Nothing else changes when the file cannot be read or no conversation is named: the run's end is recorded as it was.
    pub(super) fn learn_ref_from_history(
        &self,
        live: &LiveRuns,
        row: &mut AgentSessionRow,
        decl: &KindDecl,
    ) {
        let Some(history) = decl
            .session_ref
            .as_ref()
            .and_then(|session_ref| session_ref.history.as_ref())
        else {
            return;
        };
        if row.agent_ref.is_some() {
            return;
        }
        let Ok(workspace) = self
            .inner
            .config
            .workspaces
            .show_workspace(&row.workspace_id)
        else {
            return;
        };
        let run_dir = paths::run_dir(self.profile_dir(), &row.id);
        let Some(path) = resume_state::history_path(
            history,
            &decl.id,
            &run_dir,
            self.profile_dir(),
            self.inner.config.vendor_env.as_ref(),
        ) else {
            return;
        };
        let Some((text, complete)) = read_tail(&path) else {
            return;
        };
        // Another live session of this kind in the same folder: its conversation may be among the records.
        let others_live = live
            .keys()
            .filter(|id| **id != row.id)
            .any(|id| self.shares_folder(id, &row.kind, &workspace.path));
        let Some(conversation) = conversation_in(
            &text,
            complete,
            history,
            &workspace.path,
            row.created_at,
            others_live,
        ) else {
            return;
        };
        if matches!(
            self.store()
                .set_agent_session_ref_if_unset(&row.id, &conversation),
            Ok(true)
        ) {
            row.agent_ref = Some(conversation);
        }
    }

    /// Whether session `id` is a session of `kind` whose folder is `folder`.
    fn shares_folder(&self, id: &str, kind: &str, folder: &str) -> bool {
        let Ok(Some(other)) = self.store().get_agent_session(id) else {
            return false;
        };
        other.kind == kind
            && self
                .inner
                .config
                .workspaces
                .show_workspace(&other.workspace_id)
                .is_ok_and(|workspace| same_folder(&workspace.path, folder))
    }
}

/// The conversation the records of `text` name for a run that started in `folder` at `since_ms`: the first record of that
/// folder at or after `since_ms` (file order). Two different conversations there name none while another live session of
/// the kind shares the folder. A cut read (`complete` false) must reach back before `since_ms`, or none is named. A line
/// that is not a record of the history, or whose conversation is not a UUID, is skipped.
pub(crate) fn conversation_in(
    text: &str,
    complete: bool,
    history: &HistoryRefDecl,
    folder: &str,
    since_ms: i64,
    others_live: bool,
) -> Option<String> {
    let folder = normal_folder(folder);
    let mut first: Option<String> = None;
    let mut conversations: Vec<String> = Vec::new();
    let mut reaches_start = false;
    for line in text.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(time) = record
            .get(&history.time)
            .and_then(serde_json::Value::as_i64)
        else {
            continue;
        };
        if time < since_ms {
            reaches_start = true;
            continue;
        }
        let path = record
            .get(&history.folder)
            .and_then(serde_json::Value::as_str);
        let id = record
            .get(&history.conversation)
            .and_then(serde_json::Value::as_str);
        let (Some(path), Some(id)) = (path, id) else {
            continue;
        };
        if normal_folder(path) != folder || !is_uuid(id) {
            continue;
        }
        if first.is_none() {
            first = Some(id.to_owned());
        }
        if !conversations.iter().any(|known| known == id) {
            conversations.push(id.to_owned());
        }
    }
    if !complete && !reaches_start {
        return None;
    }
    if others_live && conversations.len() > 1 {
        return None;
    }
    first
}

/// The newest [`MAX_HISTORY_BYTES`] of the file at `path`, read without following a link, and whether the whole file was
/// read. A cut read starts at a whole line. `None` when the path is not a plain file or cannot be read.
fn read_tail(path: &Path) -> Option<(String, bool)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if is_link(&meta) || !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let complete = len <= MAX_HISTORY_BYTES;
    let mut file = fs::File::open(path).ok()?;
    file.seek(SeekFrom::Start(len.saturating_sub(MAX_HISTORY_BYTES)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_HISTORY_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    if complete {
        return Some((text.into_owned(), true));
    }
    // The first line may begin before the window, so it is dropped.
    let cut = text.find('\n')?;
    Some((text[cut + 1..].to_owned(), false))
}

/// Whether two folder paths name the same folder: see [`normal_folder`].
fn same_folder(a: &str, b: &str) -> bool {
    normal_folder(a) == normal_folder(b)
}

/// A folder path for comparison: without a `\\?\` prefix or trailing separators, and on Windows with `\` and no case.
/// Other systems compare the exact path.
fn normal_folder(path: &str) -> String {
    let path = path
        .strip_prefix(r"\\?\")
        .unwrap_or(path)
        .trim_end_matches(['\\', '/']);
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_owned()
    }
}

/// A conversation id: a UUID in its 8-4-4-4-12 hexadecimal form.
fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const FIRST: &str = "6f1d2c3a-4b5c-4d6e-8f70-123456789abc";
    const SECOND: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";
    const FOLDER: &str = "C:/work/app";

    fn history() -> HistoryRefDecl {
        HistoryRefDecl {
            dir: "{home}/.gemini/antigravity-cli".to_owned(),
            file: "history.jsonl".to_owned(),
            folder: "workspace".to_owned(),
            time: "timestamp".to_owned(),
            conversation: "conversationId".to_owned(),
        }
    }

    fn record(time: i64, folder: &str, id: &str) -> String {
        json!({ "display": "a prompt", "timestamp": time, "workspace": folder, "conversationId": id })
            .to_string()
    }

    #[test]
    fn the_first_record_of_the_folder_after_the_start_names_the_conversation() {
        let text = [
            "not json".to_owned(),
            record(10, FOLDER, SECOND),
            record(120, "C:/other", SECOND),
            record(119, FOLDER, "not-a-uuid"),
            json!({ "timestamp": "120", "workspace": FOLDER, "conversationId": SECOND })
                .to_string(),
            record(120, FOLDER, FIRST),
            record(130, FOLDER, FIRST),
        ]
        .join("\n");
        assert_eq!(
            conversation_in(&text, true, &history(), FOLDER, 100, false).as_deref(),
            Some(FIRST)
        );
    }

    #[test]
    fn two_conversations_name_none_while_another_live_session_shares_the_folder() {
        let text = [record(120, FOLDER, FIRST), record(130, FOLDER, SECOND)].join("\n");
        assert_eq!(
            conversation_in(&text, true, &history(), FOLDER, 100, true),
            None
        );
        assert_eq!(
            conversation_in(&text, true, &history(), FOLDER, 100, false).as_deref(),
            Some(FIRST)
        );
    }

    #[test]
    fn a_cut_read_must_reach_back_before_the_start() {
        let window = record(120, FOLDER, FIRST);
        assert_eq!(
            conversation_in(&window, false, &history(), FOLDER, 100, false),
            None
        );
        let reaching = [record(50, FOLDER, SECOND), record(120, FOLDER, FIRST)].join("\n");
        assert_eq!(
            conversation_in(&reaching, false, &history(), FOLDER, 100, false).as_deref(),
            Some(FIRST)
        );
    }

    #[test]
    fn folders_compare_without_trailing_separators_and_on_windows_without_case() {
        assert!(same_folder("C:/work/app/", "C:/work/app"));
        if cfg!(windows) {
            assert!(same_folder(r"\\?\C:\Work\App", "c:/work/app"));
        } else {
            assert!(!same_folder("C:/Work", "c:/work"));
        }
    }

    #[test]
    fn a_large_history_is_read_from_its_end_and_the_cut_line_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.jsonl");
        let filler = format!("{}\n", "x".repeat(1024));
        let body = filler.repeat(5000) + &record(200, FOLDER, FIRST) + "\n";
        fs::write(&path, body).unwrap();
        let (text, complete) = read_tail(&path).expect("a plain file");
        assert!(!complete);
        assert_eq!(text.lines().next(), Some("x".repeat(1024).as_str()));
        assert!(text.ends_with(&format!("{}\n", record(200, FOLDER, FIRST))));
    }

    #[test]
    fn the_built_in_antigravity_kind_learns_its_ref_and_its_package_copy_is_identical() {
        let decl = crate::built_ins()
            .into_iter()
            .find(|decl| decl.id == "antigravity")
            .expect("the built-in antigravity kind");
        let history = decl
            .session_ref
            .as_ref()
            .and_then(|session_ref| session_ref.history.as_ref())
            .expect("a history source");
        assert_eq!(history.conversation, "conversationId");
        assert!(decl.resumable());
        assert_eq!(
            include_str!("../../kinds/antigravity.json"),
            include_str!(
                "../../../../packages/agents/massorca.antigravity/agents/antigravity.json"
            )
        );
    }
}
