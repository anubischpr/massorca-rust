//! The rows the composer's `@` menu offers, as plain data: the agent kinds with a usable sign-in,
//! the sessions of the same workspace and the files a workspace search finds. The shell turns each
//! row into a menu item with its icon.

use massorca_protocol::methods::agents::AgentKind;
use massorca_protocol::methods::files::{FileKind, FileMatch};

use super::agent_kinds::session_kind_choices;

/// What a mention row points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionTarget {
    /// An agent kind, by its id (`antigravity`).
    Agent(String),
    /// A session, by its id.
    Session(String),
    /// A workspace-relative file path, which travels as an attachment.
    File(String),
}

/// One row of the menu as data: what it points at, its name and its secondary text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionRow {
    pub target: MentionTarget,
    pub label: String,
    pub detail: Option<String>,
}

/// A session the mention menu may list, as the menu needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionCandidate {
    pub id: String,
    pub title: String,
    pub agent_name: String,
    pub archived: bool,
    /// When the agent last reported activity, in ms since the Unix epoch; None before its first report.
    pub last_activity_ms: Option<i64>,
}

/// The agent kinds the composer can mention: those with a usable sign-in, in the model picker's order.
pub fn agent_rows(kinds: &[AgentKind]) -> Vec<MentionRow> {
    session_kind_choices(kinds)
        .into_iter()
        .filter(|choice| choice.unavailable.is_none())
        .map(|choice| MentionRow {
            target: MentionTarget::Agent(choice.id),
            label: choice.name,
            detail: None,
        })
        .collect()
}

/// The sessions of the workspace other than `current`, newest activity first. Archived sessions
/// are left out, and a session that never reported activity comes last.
pub fn session_rows(candidates: &[SessionCandidate], current: &str) -> Vec<MentionRow> {
    let mut found: Vec<&SessionCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.id != current && !candidate.archived)
        .collect();
    found.sort_by_key(|candidate| std::cmp::Reverse(candidate.last_activity_ms));
    found
        .into_iter()
        .map(|candidate| MentionRow {
            target: MentionTarget::Session(candidate.id.clone()),
            label: candidate.title.clone(),
            detail: Some(candidate.agent_name.clone()),
        })
        .collect()
}

/// The files a workspace search found: each named by its file name, with its folder as the secondary text.
/// Folders and other entries are left out.
pub fn file_rows(matches: &[FileMatch]) -> Vec<MentionRow> {
    matches
        .iter()
        .filter(|found| matches!(found.kind, FileKind::File))
        .map(|found| {
            let (folder, name) = match found.path.rfind('/') {
                Some(at) => (
                    Some(found.path[..at].to_owned()),
                    found.path[at + 1..].to_owned(),
                ),
                None => (None, found.path.clone()),
            };
            MentionRow {
                target: MentionTarget::File(found.path.clone()),
                label: name,
                detail: folder,
            }
        })
        .collect()
}

/// Whether a file search started for the query id `asked` is still the newest. A search that waited out a newer
/// keystroke does not run, and an answer that comes after one does not replace the rows.
pub fn is_latest(asked: u64, latest: u64) -> bool {
    asked == latest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, activity: Option<i64>, archived: bool) -> SessionCandidate {
        SessionCandidate {
            id: id.to_owned(),
            title: format!("title {id}"),
            agent_name: "Codex".to_owned(),
            archived,
            last_activity_ms: activity,
        }
    }

    fn ids(rows: &[MentionRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match &row.target {
                MentionTarget::Session(id) => id.clone(),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn sessions_list_newest_activity_first_without_the_current_one_or_archived_ones() {
        let candidates = [
            candidate("old", Some(10), false),
            candidate("current", Some(99), false),
            candidate("new", Some(30), false),
            candidate("gone", Some(50), true),
            candidate("silent", None, false),
        ];
        assert_eq!(
            ids(&session_rows(&candidates, "current")),
            ["new", "old", "silent"],
            "the current and archived sessions are left out; one without activity comes last"
        );
    }

    #[test]
    fn a_session_row_names_its_agent_as_the_secondary_text() {
        let rows = session_rows(&[candidate("a", Some(1), false)], "other");
        assert_eq!(rows[0].label, "title a");
        assert_eq!(rows[0].detail.as_deref(), Some("Codex"));
    }

    #[test]
    fn a_search_is_current_only_while_its_query_is_the_newest() {
        assert!(is_latest(4, 4));
        assert!(
            !is_latest(4, 5),
            "the user typed on, so the older search is stale"
        );
    }

    #[test]
    fn no_declared_kinds_means_no_agent_rows() {
        let rows = agent_rows(&[]);
        assert!(rows.is_empty(), "no kinds, no rows");
    }

    #[test]
    fn a_file_is_named_by_its_name_with_its_folder_as_the_detail() {
        let found = [
            FileMatch {
                path: "docs/design/components/Composer.md".to_owned(),
                path_lossy: false,
                kind: FileKind::File,
            },
            FileMatch {
                path: "docs/design".to_owned(),
                path_lossy: false,
                kind: FileKind::Dir,
            },
            FileMatch {
                path: "README.md".to_owned(),
                path_lossy: false,
                kind: FileKind::File,
            },
        ];
        let rows = file_rows(&found);
        assert_eq!(rows.len(), 2, "folders are left out");
        assert_eq!(rows[0].label, "Composer.md");
        assert_eq!(rows[0].detail.as_deref(), Some("docs/design/components"));
        assert_eq!(rows[1].label, "README.md");
        assert_eq!(rows[1].detail, None, "a file at the root has no folder");
        assert_eq!(
            rows[0].target,
            MentionTarget::File("docs/design/components/Composer.md".to_owned())
        );
    }
}
