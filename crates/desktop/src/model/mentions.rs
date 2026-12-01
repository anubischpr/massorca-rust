//! The rows the composer's `@` menu offers, as plain data: the agent kinds with a usable sign-in
//! and the sessions of the same workspace. The shell turns each row into a menu item with its icon.
//! Files wait for the service's file search, which the shell does not reach yet.

use massorca_protocol::methods::agents::AgentKind;

use super::agent_kinds::session_kind_choices;

/// What a mention row points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionTarget {
    /// An agent kind, by its id (`antigravity`).
    Agent(String),
    /// A session, by its id.
    Session(String),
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
    found.sort_by(|a, b| b.last_activity_ms.cmp(&a.last_activity_ms));
    found
        .into_iter()
        .map(|candidate| MentionRow {
            target: MentionTarget::Session(candidate.id.clone()),
            label: candidate.title.clone(),
            detail: Some(candidate.agent_name.clone()),
        })
        .collect()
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
    fn no_declared_kinds_means_no_agent_rows() {
        let rows = agent_rows(&[]);
        assert!(rows.is_empty(), "no kinds, no rows");
    }
}
