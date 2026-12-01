//! The Project sidebar's Sessions tab: the project's top sessions in three groups, each row two lines (D-AG-22, A101).
//! Free of GPUI, so the rules test without a window.

use super::session_tooltip::{SessionTooltip, session_tooltip};
use super::shell::{Agent, AgentState, SessionRow};

/// The tab's groups, in the order it shows them (D-AG-22).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabGroup {
    /// A session waiting for the person.
    NeedsYou,
    /// A session that is running.
    Running,
    /// Every other session.
    Recent,
}

impl TabGroup {
    /// The heading the tab shows above the group.
    pub fn header(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::Recent => "Recent",
        }
    }
}

/// The group a top session sits in: waiting for the person, running, or recent.
pub fn group_of(state: AgentState) -> TabGroup {
    match state {
        AgentState::Waiting => TabGroup::NeedsYou,
        AgentState::Running => TabGroup::Running,
        _ => TabGroup::Recent,
    }
}

/// One session row of the tab: its first line (glyph, agent, title and last activity) and its second (the preview).
#[derive(Clone, Debug, PartialEq)]
pub struct TabRow {
    pub id: String,
    pub title: String,
    pub agent: Agent,
    pub state: AgentState,
    /// 0 for a top session; a child indents one step per level (A85).
    pub depth: usize,
    pub last_activity_ms: Option<i64>,
    /// The start of the last message; the second line is empty without one.
    pub preview: Option<String>,
    pub tooltip: SessionTooltip,
    pub workspace_id: String,
}

/// A group of the tab and its rows, in order.
#[derive(Clone, Debug, PartialEq)]
pub struct TabSection {
    pub group: TabGroup,
    pub rows: Vec<TabRow>,
}

/// The tab's sections from the project's top sessions, each with its children below it. Archived sessions are left out.
/// A group lists its top sessions by last activity, newest first; a child follows its parent in the parent's group.
pub fn sessions_tab_sections(top: &[SessionRow]) -> Vec<TabSection> {
    let mut tops: Vec<&SessionRow> = top.iter().filter(|session| !session.archived).collect();
    tops.sort_by(|a, b| {
        b.last_activity_ms
            .cmp(&a.last_activity_ms)
            .then_with(|| a.title.cmp(&b.title))
    });
    [TabGroup::NeedsYou, TabGroup::Running, TabGroup::Recent]
        .into_iter()
        .filter_map(|group| {
            let mut rows = Vec::new();
            for session in tops
                .iter()
                .filter(|session| group_of(session.state) == group)
            {
                push_rows(&mut rows, session, 0);
            }
            (!rows.is_empty()).then_some(TabSection { group, rows })
        })
        .collect()
}

fn push_rows(rows: &mut Vec<TabRow>, session: &SessionRow, depth: usize) {
    rows.push(TabRow {
        id: session.id.clone(),
        title: session.title.clone(),
        agent: session.agent,
        state: session.state,
        depth,
        last_activity_ms: session.last_activity_ms,
        preview: session.preview.clone(),
        tooltip: session_tooltip(session),
        workspace_id: session.workspace_id.clone(),
    });
    for child in session.children.iter().filter(|child| !child.archived) {
        push_rows(rows, child, depth + 1);
    }
}

/// Whether a row is drawn dimmed: its host is unreachable, so its label reads as tertiary (D-AG-22 States).
pub fn is_dimmed(state: AgentState) -> bool {
    matches!(state, AgentState::Unreachable)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE_MS: i64 = 60_000;

    #[test]
    fn only_an_unreachable_row_is_dimmed() {
        assert!(is_dimmed(AgentState::Unreachable));
        for state in [
            AgentState::Running,
            AgentState::Waiting,
            AgentState::Idle,
            AgentState::Done,
            AgentState::Error,
        ] {
            assert!(!is_dimmed(state), "{state:?}");
        }
    }

    fn session(id: &str, state: AgentState, last_activity_ms: Option<i64>) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: id.into(),
            agent: Agent::Claude,
            state,
            workspace_id: "w1".into(),
            terminal_id: None,
            branch: Some("feat/x".into()),
            path: Some("D:/w".into()),
            place: None,
            own_worktree: false,
            can_bring_back: false,
            unread: false,
            archived: false,
            last_activity_ms,
            agent_name: "Claude".into(),
            model_label: None,
            preview: None,
            review: None,
            children: Vec::new(),
        }
    }

    fn ids(section: &TabSection) -> Vec<&str> {
        section.rows.iter().map(|row| row.id.as_str()).collect()
    }

    #[test]
    fn waiting_sessions_need_you_running_ones_run_and_the_rest_are_recent() {
        let sections = sessions_tab_sections(&[
            session("ask", AgentState::Waiting, Some(0)),
            session("run", AgentState::Running, Some(0)),
            session("done", AgentState::Done, Some(0)),
        ]);
        let groups: Vec<TabGroup> = sections.iter().map(|section| section.group).collect();
        assert_eq!(
            groups,
            [TabGroup::NeedsYou, TabGroup::Running, TabGroup::Recent]
        );
        assert_eq!(ids(&sections[0]), ["ask"]);
        assert_eq!(ids(&sections[1]), ["run"]);
        assert_eq!(ids(&sections[2]), ["done"]);
    }

    #[test]
    fn a_group_lists_its_sessions_by_last_activity_newest_first_and_none_last() {
        let sections = sessions_tab_sections(&[
            session("old", AgentState::Done, Some(MINUTE_MS)),
            session("never", AgentState::Idle, None),
            session("new", AgentState::Done, Some(5 * MINUTE_MS)),
        ]);
        assert_eq!(sections.len(), 1);
        assert_eq!(ids(&sections[0]), ["new", "old", "never"]);
    }

    #[test]
    fn a_child_follows_its_parent_in_the_parents_group_one_level_deeper() {
        let mut parent = session("parent", AgentState::Done, Some(0));
        parent.children = vec![session("child", AgentState::Running, Some(0))];
        let sections = sessions_tab_sections(&[parent]);
        assert_eq!(sections.len(), 1, "the child stays with its parent");
        assert_eq!(sections[0].group, TabGroup::Recent);
        let depths: Vec<usize> = sections[0].rows.iter().map(|row| row.depth).collect();
        assert_eq!(depths, [0, 1]);
    }

    #[test]
    fn archived_sessions_and_their_children_are_left_out() {
        let mut parent = session("parent", AgentState::Done, Some(0));
        parent.children = vec![SessionRow {
            archived: true,
            ..session("child", AgentState::Done, Some(0))
        }];
        let archived = SessionRow {
            archived: true,
            ..session("gone", AgentState::Waiting, Some(0))
        };
        let sections = sessions_tab_sections(&[parent, archived]);
        assert_eq!(sections.len(), 1);
        assert_eq!(ids(&sections[0]), ["parent"]);
    }

    #[test]
    fn a_project_with_no_sessions_has_no_sections() {
        assert!(sessions_tab_sections(&[]).is_empty());
    }
}
