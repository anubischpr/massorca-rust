//! The Sidebar's rows in each mode: the Workspaces navigation and project tree. The tree is project, then
//! its sessions directly beneath it; it has no host or workspace row (A97). The Bot Teams rows come from
//! the teams sidebar (D-WS-29); here Bot Teams is only the marker (A9, A10, A83).

use std::collections::{BTreeSet, HashSet};

use super::navigation::{Mode, Page};
use super::project_icon::ProjectGlyph;
use super::service_view::LOCAL_HOST;
use super::session_tooltip::{SessionTooltip, session_tooltip};
use super::shell::{
    Agent, AgentState, HostReach, ProjectGroup, SessionRow, ShellSnapshot, WorkspaceRow,
};
use super::workspace_flow::NO_PROJECT_LABEL;
use massorca_protocol::methods::teams::TeamCharacter;

/// The Bot Teams character controlling a session shown in the Workspaces sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTeamCharacter {
    pub character: TeamCharacter,
    pub label: String,
}

/// The icon of a navigation row. The view maps each kind to a Lucide icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKind {
    Prototypes,
    Tasks,
    Automations,
    Mobile,
}

/// A row above or instead of the tree: a link to a page, or a placeholder with none yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavRow {
    pub kind: NavKind,
    pub label: &'static str,
    /// A trailing count, such as the number of prototypes.
    pub count: Option<u32>,
    pub page: Option<Page>,
    /// A closed disclosure chevron at the trailing edge (Prototypes, D-WS-01).
    pub chevron: bool,
}

/// One row of the project tree, top to bottom: a project, then its sessions directly beneath it (A97).
#[derive(Clone, Debug, PartialEq)]
pub enum TreeRow {
    Project {
        /// The project's id, for collapsing it.
        id: String,
        name: String,
        /// The icon drawn before the name (decision 0091).
        icon: ProjectGlyph,
        /// The owner or org shown after the name, when the project has one (A10).
        owner: Option<String>,
        /// A folder that is not a Git repository: its row shows the No Git marker (WS-02).
        plain_folder: bool,
        /// Whether its rows are listed below it (A10).
        expanded: bool,
    },
    /// One session at `depth` (0 for a top session, 1 for its child sessions, A83).
    Session {
        /// The session's id, for the actions on its row.
        id: String,
        /// The session's title, or its branch (or folder name) until the agent sets one (A97).
        title: String,
        agent: Agent,
        state: AgentState,
        depth: usize,
        selected: bool,
        /// An unread session: shown with a dot (WS-33).
        unread: bool,
        /// Whether the row offers to bring this child back.
        can_bring_back: bool,
        /// The row tooltip's facts: the title, the agent and model, the place and the last activity (A101).
        tooltip: SessionTooltip,
        /// The workspace the session runs in, for the row menu.
        workspace_id: String,
        /// Its host is unreachable, so the row dims (A10).
        dimmed: bool,
        /// Its workspace is archived (decision 0187): dimmed and marked Archived under Show archived.
        archived: bool,
        /// Its workspace is pinned (decision 0187): shown with a Pinned badge without reordering.
        pinned: bool,
        /// Its host is This PC, so the row's folder can be opened here (Open folder).
        local: bool,
        /// The paired host the session runs on; None for a session of This PC (STAT-16).
        host: Option<String>,
    },
    /// A workspace with no session yet: one idle row where its first session will appear (A97).
    Placeholder {
        /// The workspace it stands for, for the row menu.
        workspace_id: String,
        /// The project's own checkout, which the row marks as in place.
        in_place: bool,
        /// The branch, or the folder's name for a plain folder.
        title: String,
        agent: Agent,
        /// The row tooltip: "branch · worktree path", or the folder path.
        tooltip: Option<String>,
        /// Its host is unreachable, so the row dims (A10).
        dimmed: bool,
        /// Its workspace is archived (decision 0187): dimmed and marked Archived under Show archived.
        archived: bool,
        /// Its workspace is pinned (decision 0187): shown with a Pinned badge without reordering.
        pinned: bool,
        /// Its host is This PC, so the row's folder can be opened here (Open folder).
        local: bool,
        /// The paired host the workspace runs on; None for a workspace of This PC.
        host: Option<String>,
    },
}

/// The indent of a project and a top session, in px from the Sidebar's edge (A97).
pub const PROJECT_INDENT: f32 = 8.0;
pub const SESSION_INDENT: f32 = 24.0;
/// A child session's indent: its agent mark lines up with the first letter of its parent's title (A85).
pub const CHILD_INDENT: f32 = 46.0;

/// The indent of a session `depth` levels below the top: each child step adds the same 22 px.
pub fn session_indent(depth: usize) -> f32 {
    match depth {
        0 => SESSION_INDENT,
        depth => CHILD_INDENT + (depth - 1) as f32 * (CHILD_INDENT - SESSION_INDENT),
    }
}

/// What the Sidebar lists in the current mode.
#[derive(Clone, Debug, PartialEq)]
pub enum SidebarContent {
    Workspaces {
        nav: Vec<NavRow>,
        tree: Vec<TreeRow>,
    },
    /// The teams sidebar, which the teams module builds from the Bot Teams state (D-WS-29).
    BotTeams,
}

/// The Sidebar's content for a mode, with the open session marked as selected.
pub fn sidebar_content(snapshot: &ShellSnapshot, mode: Mode) -> SidebarContent {
    match mode {
        Mode::Workspaces => SidebarContent::Workspaces {
            nav: vec![
                NavRow {
                    kind: NavKind::Prototypes,
                    label: "Prototypes",
                    count: Some(snapshot.prototypes),
                    page: None,
                    chevron: true,
                },
                NavRow {
                    kind: NavKind::Tasks,
                    label: "Tasks",
                    count: None,
                    page: Some(Page::Tasks),
                    chevron: false,
                },
                NavRow {
                    kind: NavKind::Automations,
                    label: "Automations",
                    count: None,
                    page: Some(Page::Automations),
                    chevron: false,
                },
                NavRow {
                    kind: NavKind::Mobile,
                    label: "MassOrca Mobile",
                    count: None,
                    page: None,
                    chevron: false,
                },
            ],
            tree: flatten(&snapshot.projects, snapshot.active_session.as_deref()),
        },
        Mode::BotTeams => SidebarContent::BotTeams,
    }
}

/// The snapshot without its archived sessions and archived workspaces: what the Sidebar lists while
/// Show archived is off (decisions 0163, 0187).
pub fn without_archived(snapshot: &ShellSnapshot) -> ShellSnapshot {
    let mut visible = snapshot.clone();
    for project in &mut visible.projects {
        for host in &mut project.hosts {
            let archived_workspaces: HashSet<String> = host
                .workspaces
                .iter()
                .filter(|workspace| workspace.archived)
                .map(|workspace| workspace.id.clone())
                .collect();
            host.sessions = unarchived(&host.sessions, &archived_workspaces);
            host.placeholders.retain(|placeholder| {
                !placeholder.archived && !archived_workspaces.contains(&placeholder.workspace_id)
            });
            host.workspaces.retain(|workspace| !workspace.archived);
        }
    }
    visible
}

fn unarchived(sessions: &[SessionRow], archived_workspaces: &HashSet<String>) -> Vec<SessionRow> {
    sessions
        .iter()
        .filter(|session| !session.archived && !archived_workspaces.contains(&session.workspace_id))
        .map(|session| SessionRow {
            children: unarchived(&session.children, archived_workspaces),
            ..session.clone()
        })
        .collect()
}

/// The row tooltip of a worktree or a folder: "branch · path", the path alone for a folder (A97).
pub fn tooltip_for(branch: Option<&str>, path: Option<&str>) -> Option<String> {
    match (branch, path) {
        (Some(branch), Some(path)) => Some(format!("{branch} · {path}")),
        (Some(branch), None) => Some(branch.to_owned()),
        (None, Some(path)) => Some(path.to_owned()),
        (None, None) => None,
    }
}

fn flatten(projects: &[ProjectGroup], active: Option<&str>) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    for project in projects {
        // The "No project" group is listed only while it has sessions or a workspace awaiting one (A95, A97).
        let empty = project
            .hosts
            .iter()
            .all(|host| host.sessions.is_empty() && host.placeholders.is_empty());
        if project.name == NO_PROJECT_LABEL && empty {
            continue;
        }
        rows.push(TreeRow::Project {
            id: project.id.clone(),
            name: project.name.clone(),
            icon: project.icon.clone(),
            owner: project.owner.clone(),
            plain_folder: project.plain_folder,
            expanded: true,
        });
        for host in &project.hosts {
            let dimmed = matches!(host.reach, HostReach::Unreachable { .. });
            let local = host.name == LOCAL_HOST;
            let host_name = (!local).then(|| host.name.clone());
            for session in &host.sessions {
                push_session(
                    &mut rows,
                    session,
                    &host.workspaces,
                    0,
                    active,
                    dimmed,
                    local,
                    host_name.as_deref(),
                );
            }
            for placeholder in &host.placeholders {
                let (ws_archived, ws_pinned) =
                    workspace_flags(&host.workspaces, &placeholder.workspace_id);
                rows.push(TreeRow::Placeholder {
                    workspace_id: placeholder.workspace_id.clone(),
                    in_place: placeholder.in_place,
                    title: placeholder.title.clone(),
                    agent: placeholder.agent,
                    tooltip: tooltip_for(
                        placeholder.branch.as_deref(),
                        placeholder.path.as_deref(),
                    ),
                    dimmed,
                    archived: placeholder.archived || ws_archived,
                    pinned: placeholder.pinned || ws_pinned,
                    local,
                    host: host_name.clone(),
                });
            }
        }
    }
    rows
}

/// The tree with its collapsed projects folded: a collapsed project keeps its row and hides the rows
/// below it, up to the next project (A10, SidebarTree.md).
pub fn collapse_projects(tree: Vec<TreeRow>, collapsed: &BTreeSet<String>) -> Vec<TreeRow> {
    let mut out = Vec::with_capacity(tree.len());
    let mut hidden = false;
    for row in tree {
        match row {
            TreeRow::Project {
                id,
                name,
                icon,
                owner,
                plain_folder,
                ..
            } => {
                let expanded = !collapsed.contains(&id);
                hidden = !expanded;
                out.push(TreeRow::Project {
                    id,
                    name,
                    icon,
                    owner,
                    plain_folder,
                    expanded,
                });
            }
            row if !hidden => out.push(row),
            _ => {}
        }
    }
    out
}

fn workspace_flags(workspaces: &[WorkspaceRow], workspace_id: &str) -> (bool, bool) {
    workspaces
        .iter()
        .find(|workspace| workspace.id == workspace_id)
        .map_or((false, false), |workspace| {
            (workspace.archived, workspace.pinned)
        })
}

#[expect(
    clippy::too_many_arguments,
    reason = "session flattening passes inherited host and selection metadata directly"
)]
fn push_session(
    rows: &mut Vec<TreeRow>,
    session: &SessionRow,
    workspaces: &[WorkspaceRow],
    depth: usize,
    active: Option<&str>,
    dimmed: bool,
    local: bool,
    host: Option<&str>,
) {
    let (archived, pinned) = workspace_flags(workspaces, &session.workspace_id);
    let host_owned = host.map(str::to_owned);
    rows.push(TreeRow::Session {
        id: session.id.clone(),
        title: session.title.clone(),
        agent: session.agent,
        state: session.state,
        depth,
        selected: active == Some(session.id.as_str()),
        unread: session.unread,
        can_bring_back: session.can_bring_back,
        tooltip: session_tooltip(session).with_host(host_owned.clone()),
        workspace_id: session.workspace_id.clone(),
        dimmed,
        archived,
        pinned,
        local,
        host: host_owned,
    });
    for child in &session.children {
        push_session(
            rows,
            child,
            workspaces,
            depth + 1,
            active,
            dimmed,
            local,
            host,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{DataSource, SampleDataSource};
    use crate::model::session_tooltip::SessionPlace;
    use crate::model::shell::{HostGroup, PlaceholderRow, StatusBarModel};

    fn sample() -> ShellSnapshot {
        SampleDataSource.snapshot()
    }

    fn labels(rows: &[NavRow]) -> Vec<&'static str> {
        rows.iter().map(|row| row.label).collect()
    }

    fn tree_of(snapshot: &ShellSnapshot) -> Vec<TreeRow> {
        let SidebarContent::Workspaces { tree, .. } = sidebar_content(snapshot, Mode::Workspaces)
        else {
            panic!("workspaces content expected");
        };
        tree
    }

    fn sample_session(id: &str) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: id.into(),
            agent: Agent::Claude,
            state: AgentState::Idle,
            workspace_id: "w".into(),
            terminal_id: None,
            branch: Some("feat/x".into()),
            path: Some("D:/w".into()),
            place: None,
            own_worktree: false,
            can_bring_back: false,
            unread: false,
            archived: false,
            last_activity_ms: None,
            agent_name: String::new(),
            model_label: None,
            preview: None,
            children: Vec::new(),
        }
    }

    fn host_with(sessions: Vec<SessionRow>, reach: HostReach) -> HostGroup {
        HostGroup {
            name: "This PC".into(),
            reach,
            workspaces: Vec::new(),
            sessions,
            placeholders: Vec::new(),
        }
    }

    fn placeholder(workspace_id: &str) -> PlaceholderRow {
        PlaceholderRow {
            workspace_id: workspace_id.into(),
            title: "feat/new".into(),
            agent: Agent::Codex,
            branch: Some("feat/new".into()),
            path: Some("D:/new".into()),
            in_place: false,
            archived: false,
            pinned: false,
        }
    }

    fn snapshot_of(projects: Vec<ProjectGroup>) -> ShellSnapshot {
        ShellSnapshot {
            projects,
            usage: Vec::new(),
            status: StatusBarModel {
                waiting: 0,
                running: 0,
                memory: None,
                terminals: 0,
                ports: None,
                hosts_total: 1,
                hosts_unreachable: 0,
            },
            session_title: None,
            active_session: None,
            prototypes: 0,
            service_status: None,
            service_notice: None,
            preflight: None,
        }
    }

    #[test]
    fn workspaces_list_the_navigation_rows_with_their_pages() {
        let SidebarContent::Workspaces { nav, .. } = sidebar_content(&sample(), Mode::Workspaces)
        else {
            panic!("workspaces content expected");
        };
        assert_eq!(
            labels(&nav),
            vec!["Prototypes", "Tasks", "Automations", "MassOrca Mobile"]
        );
        assert_eq!(nav[0].count, Some(3));
        assert_eq!(nav[2].page, Some(Page::Automations));
        assert_eq!(nav[3].page, None);
    }

    #[test]
    fn only_prototypes_shows_a_chevron() {
        let SidebarContent::Workspaces { nav, .. } = sidebar_content(&sample(), Mode::Workspaces)
        else {
            panic!("workspaces content expected");
        };
        let chevrons: Vec<bool> = nav.iter().map(|row| row.chevron).collect();
        assert_eq!(chevrons, [true, false, false, false]);
    }

    #[test]
    fn the_tree_has_project_and_session_rows_without_host_or_workspace_rows() {
        let tree = tree_of(&sample());
        // 2 projects and 6 sessions (three of them children of another): no host or workspace row.
        assert_eq!(tree.len(), 8);
        assert_eq!(
            tree[0],
            TreeRow::Project {
                id: "massorca-rust".into(),
                name: "massorca-rust".into(),
                icon: ProjectGlyph::Folder,
                owner: None,
                plain_folder: false,
                expanded: true,
            }
        );
        assert!(matches!(
            tree[1],
            TreeRow::Session { ref title, depth: 0, local: true, host: None, .. }
                if title == "Implementation of master catalogs"
        ));
    }

    #[test]
    fn a_session_row_carries_the_branch_and_path_as_its_tooltip() {
        let row = tree_of(&sample()).into_iter().find_map(|row| match row {
            TreeRow::Session {
                id,
                tooltip,
                workspace_id,
                ..
            } if id == "s2" => Some((tooltip.place, workspace_id)),
            _ => None,
        });
        assert_eq!(
            row,
            Some((
                Some(SessionPlace::Branch("pr/store".to_owned())),
                "w2".to_owned()
            ))
        );
    }

    #[test]
    fn a_folder_session_names_its_folder_path_and_no_branch() {
        let folder = SessionRow {
            branch: None,
            path: Some("D:/notes".into()),
            ..sample_session("f1")
        };
        assert_eq!(
            session_tooltip(&folder).place,
            Some(SessionPlace::Folder("D:/notes".to_owned()))
        );
        let bare = SessionRow {
            branch: None,
            path: None,
            ..sample_session("f2")
        };
        assert_eq!(session_tooltip(&bare).place, None);
    }

    #[test]
    fn child_sessions_sit_one_level_deeper_than_their_parent() {
        let tree = tree_of(&sample());
        let depth_of = |wanted: &str| {
            tree.iter().find_map(|row| match row {
                TreeRow::Session { title, depth, .. } if title == wanted => Some(*depth),
                _ => None,
            })
        };
        assert_eq!(depth_of("Implementation of master catalogs"), Some(0));
        assert_eq!(depth_of("Feed endpoints"), Some(1));
        assert_eq!(depth_of("Catalog tests"), Some(1));
    }

    #[test]
    fn indents_are_eight_twenty_four_and_forty_six_px() {
        assert_eq!(
            [PROJECT_INDENT, SESSION_INDENT, CHILD_INDENT],
            [8.0, 24.0, 46.0]
        );
        assert_eq!(session_indent(0), 24.0);
        assert_eq!(session_indent(1), 46.0);
        // A grandchild steps in again by the same 22 px, so its mark stays under its parent's title.
        assert_eq!(session_indent(2), 68.0);
    }

    #[test]
    fn only_the_open_session_is_selected() {
        let selected: Vec<String> = tree_of(&sample())
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session {
                    title,
                    selected: true,
                    ..
                } => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(selected, vec!["Implementation of master catalogs"]);
    }

    #[test]
    fn remote_host_sessions_and_children_carry_host_and_tooltip_without_host_headers() {
        let mut parent = sample_session("r1");
        parent.children.push(sample_session("r1-child"));
        let mut remote = host_with(vec![parent], HostReach::Unreachable { minutes: 5 });
        remote.name = "VPS".into();
        remote.placeholders = vec![placeholder("w-remote")];
        let rows = tree_of(&snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![remote],
        }]));
        assert_eq!(
            rows.len(),
            4,
            "project, parent session, child session, placeholder — no host header"
        );
        assert!(matches!(
            &rows[1],
            TreeRow::Session {
                id,
                depth: 0,
                dimmed: true,
                local: false,
                host: Some(host),
                tooltip,
                ..
            } if id == "r1" && host == "VPS" && tooltip.host.as_deref() == Some("VPS")
        ));
        assert!(matches!(
            &rows[2],
            TreeRow::Session {
                id,
                depth: 1,
                dimmed: true,
                local: false,
                host: Some(host),
                tooltip,
                ..
            } if id == "r1-child" && host == "VPS" && tooltip.host.as_deref() == Some("VPS")
        ));
        assert!(matches!(
            &rows[3],
            TreeRow::Placeholder {
                workspace_id,
                dimmed: true,
                local: false,
                host: Some(host),
                ..
            } if workspace_id == "w-remote" && host == "VPS"
        ));
    }

    #[test]
    fn the_sessions_of_an_unreachable_host_dim_and_the_others_do_not() {
        let dimmed: Vec<(String, bool)> = tree_of(&sample())
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session { id, dimmed, .. } => Some((id.clone(), *dimmed)),
                _ => None,
            })
            .collect();
        assert!(dimmed.contains(&("s3".to_owned(), true)));
        assert!(dimmed.contains(&("s1".to_owned(), false)));
    }

    #[test]
    fn bot_teams_lists_no_workspace_rows() {
        assert_eq!(
            sidebar_content(&sample(), Mode::BotTeams),
            SidebarContent::BotTeams
        );
    }

    #[test]
    fn a_project_row_carries_its_icon() {
        let groups = vec![ProjectGroup {
            id: "massorca".into(),
            name: "massorca".into(),
            icon: ProjectGlyph::Emoji("🚀".into()),
            owner: None,
            plain_folder: false,
            hosts: Vec::new(),
        }];
        assert_eq!(
            flatten(&groups, None)[0],
            TreeRow::Project {
                id: "massorca".into(),
                name: "massorca".into(),
                icon: ProjectGlyph::Emoji("🚀".into()),
                owner: None,
                plain_folder: false,
                expanded: true,
            }
        );
    }

    #[test]
    fn the_no_project_group_is_hidden_while_it_has_no_sessions() {
        let empty = ProjectGroup {
            id: NO_PROJECT_LABEL.into(),
            name: NO_PROJECT_LABEL.into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![host_with(Vec::new(), HostReach::Connected)],
        };
        assert!(tree_of(&snapshot_of(vec![empty.clone()])).is_empty());

        let listed = ProjectGroup {
            hosts: vec![host_with(vec![sample_session("n1")], HostReach::Connected)],
            ..empty
        };
        let rows = tree_of(&snapshot_of(vec![listed]));
        assert_eq!(rows.len(), 2, "project and the session");
        assert!(matches!(&rows[0], TreeRow::Project { name, .. } if name == NO_PROJECT_LABEL));
    }

    #[test]
    fn a_placeholder_row_follows_its_hosts_sessions_and_carries_the_branch_tooltip() {
        let mut host = host_with(vec![sample_session("s1")], HostReach::Connected);
        host.placeholders = vec![placeholder("w9")];
        let rows = tree_of(&snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![host],
        }]));
        assert_eq!(rows.len(), 3, "project, the session, the placeholder");
        assert_eq!(
            rows[2],
            TreeRow::Placeholder {
                workspace_id: "w9".into(),
                in_place: false,
                title: "feat/new".into(),
                agent: Agent::Codex,
                tooltip: Some("feat/new · D:/new".into()),
                dimmed: false,
                archived: false,
                pinned: false,
                local: true,
                host: None,
            }
        );
    }

    #[test]
    fn a_session_on_another_host_is_not_on_this_pc() {
        let mut remote = host_with(vec![sample_session("r1")], HostReach::Connected);
        remote.name = "vps".into();
        let rows = tree_of(&snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![
                host_with(vec![sample_session("s1")], HostReach::Connected),
                remote,
            ],
        }]));
        let local: Vec<bool> = rows
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session { local, .. } => Some(*local),
                _ => None,
            })
            .collect();
        assert_eq!(local, [true, false]);
    }

    #[test]
    fn a_placeholder_on_an_unreachable_host_dims_like_its_sessions() {
        let mut host = host_with(Vec::new(), HostReach::Unreachable { minutes: 2 });
        host.placeholders = vec![placeholder("w9")];
        let rows = tree_of(&snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![host],
        }]));
        assert!(matches!(
            rows.last(),
            Some(TreeRow::Placeholder { dimmed: true, .. })
        ));
    }

    #[test]
    fn the_no_project_group_stays_listed_while_a_workspace_waits_for_its_first_session() {
        let mut host = host_with(Vec::new(), HostReach::Connected);
        host.placeholders = vec![placeholder("w9")];
        let group = ProjectGroup {
            id: NO_PROJECT_LABEL.into(),
            name: NO_PROJECT_LABEL.into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![host],
        };
        let rows = tree_of(&snapshot_of(vec![group]));
        assert_eq!(rows.len(), 2, "project and the placeholder");
    }

    #[test]
    fn a_project_owner_reaches_its_row_and_survives_collapsing() {
        let groups = vec![ProjectGroup {
            id: "oppm".into(),
            name: "oppm".into(),
            icon: ProjectGlyph::Folder,
            owner: Some("acme".into()),
            plain_folder: false,
            hosts: Vec::new(),
        }];
        let tree = flatten(&groups, None);
        assert!(matches!(
            &tree[0],
            TreeRow::Project { owner: Some(owner), .. } if owner == "acme"
        ));
        let collapsed = BTreeSet::from(["oppm".to_owned()]);
        let folded = collapse_projects(tree, &collapsed);
        assert!(matches!(
            &folded[0],
            TreeRow::Project { owner: Some(owner), expanded: false, .. } if owner == "acme"
        ));
    }

    #[test]
    fn a_plain_folder_project_row_carries_the_no_git_marker_through_collapsing() {
        let folder = ProjectGroup {
            id: "notes".into(),
            name: "notes".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: true,
            hosts: Vec::new(),
        };
        let tree = flatten(&[folder], None);
        assert!(matches!(
            &tree[0],
            TreeRow::Project {
                plain_folder: true,
                ..
            }
        ));
        let collapsed = BTreeSet::from(["notes".to_owned()]);
        let folded = collapse_projects(tree, &collapsed);
        assert!(matches!(
            &folded[0],
            TreeRow::Project {
                plain_folder: true,
                expanded: false,
                ..
            }
        ));
    }

    #[test]
    fn a_stopped_session_stays_listed_however_many_sessions_there_are() {
        let sessions: Vec<SessionRow> = (1..=9).map(|n| sample_session(&format!("s{n}"))).collect();
        let snapshot = snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: false,
            hosts: vec![host_with(sessions, HostReach::Connected)],
        }]);
        let listed = tree_of(&snapshot)
            .iter()
            .filter(|row| matches!(row, TreeRow::Session { .. }))
            .count();
        assert_eq!(listed, 9);
    }

    #[test]
    fn a_collapsed_project_keeps_its_row_and_hides_the_rows_below_it() {
        let collapsed = BTreeSet::from(["massorca-rust".to_owned()]);
        let rows = collapse_projects(tree_of(&sample()), &collapsed);
        assert_eq!(
            rows.len(),
            3,
            "the collapsed project's row, then the other project and its session"
        );
        assert!(matches!(
            &rows[0],
            TreeRow::Project { id, expanded: false, .. } if id == "massorca-rust"
        ));
        assert!(matches!(
            &rows[1],
            TreeRow::Project { id, expanded: true, .. } if id == "datalake"
        ));
    }

    #[test]
    fn without_archived_hides_archived_workspaces_and_tree_preserves_order_for_pinned() {
        let mut s1 = sample_session("s1");
        s1.workspace_id = "w1".into();
        let mut s2 = sample_session("s2");
        s2.workspace_id = "w2".into();
        let mut ph3 = placeholder("w3");
        ph3.archived = true;
        let mut ph4 = placeholder("w4");
        ph4.pinned = true;

        let mut host = host_with(vec![s1, s2], HostReach::Connected);
        host.workspaces = vec![
            WorkspaceRow {
                id: "w1".into(),
                name: "one".into(),
                branch: None,
                usage_slot: 1,
                archived: false,
                pinned: false,
            },
            WorkspaceRow {
                id: "w2".into(),
                name: "two".into(),
                branch: Some("feat/two".into()),
                usage_slot: 2,
                archived: true,
                pinned: true,
            },
            WorkspaceRow {
                id: "w3".into(),
                name: "three".into(),
                branch: None,
                usage_slot: 3,
                archived: true,
                pinned: false,
            },
            WorkspaceRow {
                id: "w4".into(),
                name: "four".into(),
                branch: None,
                usage_slot: 4,
                archived: false,
                pinned: true,
            },
        ];
        host.placeholders = vec![ph3, ph4];
        let snapshot = snapshot_of(vec![ProjectGroup {
            id: "p".into(),
            name: "p".into(),
            icon: ProjectGlyph::Folder,
            owner: None,
            plain_folder: true,
            hosts: vec![host],
        }]);

        let hidden = tree_of(&without_archived(&snapshot));
        let visible_ids: Vec<&str> = hidden
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session { id, .. } => Some(id.as_str()),
                TreeRow::Placeholder { workspace_id, .. } => Some(workspace_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(visible_ids, vec!["s1", "w4"]);

        let shown = tree_of(&snapshot);
        let all_flags: Vec<(&str, bool, bool)> = shown
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session {
                    id,
                    archived,
                    pinned,
                    ..
                } => Some((id.as_str(), *archived, *pinned)),
                TreeRow::Placeholder {
                    workspace_id,
                    archived,
                    pinned,
                    ..
                } => Some((workspace_id.as_str(), *archived, *pinned)),
                _ => None,
            })
            .collect();
        // Order stays oldest-first even when w2 and w4 are pinned.
        assert_eq!(
            all_flags,
            vec![
                ("s1", false, false),
                ("s2", true, true),
                ("w3", true, false),
                ("w4", false, true),
            ]
        );
    }
}
