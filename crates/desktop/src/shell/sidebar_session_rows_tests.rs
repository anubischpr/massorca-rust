//! The Sidebar's session rows on a service store (A97): each session row sits under its host, with no
//! workspace row between them, and a child session sits under its parent. A scripted handle answers
//! nothing, so no window opens.

use super::Shell;
use super::service_tests::{Rig, click, draw, rig, setup};
use crate::data::{DataSource, SampleDataSource};
use crate::model::canvas::Canvas;
use crate::model::session_menu::SessionMenuId;
use crate::model::shell::ShellSnapshot;
use crate::model::sidebar::{SidebarContent, TreeRow};
use crate::model::teams::SampleTeamsSource;
use crate::service::fixtures::{agent, workspace};
use crate::service::{Command, HostAgents, HostLink, HostSessionsRead, StoreUpdate};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use massorca_client::HostRecord;
use massorca_protocol::methods::agents::AgentSession;

/// Creates workspace w2 on the rig's project p1 with the Claude kind chosen and no session yet.
fn created_without_a_session(rig: &Rig, cx: &mut VisualTestContext) {
    let created = workspace("w2", "p1", "feat-b", 2);
    rig.updates
        .send(StoreUpdate::WorkspaceKindChosen {
            workspace: "w2".into(),
            kind: "claude".into(),
        })
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(created))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

#[gpui::test]
fn only_an_in_place_workspace_marks_its_placeholder_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    created_without_a_session(&rig, cx);
    assert!(cx.debug_bounds("sidebar-placeholder-w2").is_some());
    assert!(
        cx.debug_bounds("sidebar-in-place-w2").is_none(),
        "a worktree is not marked in place"
    );
    let mut checkout = workspace("w3", "p1", "alpha", 3);
    checkout.in_place = true;
    rig.updates
        .send(StoreUpdate::WorkspaceKindChosen {
            workspace: "w3".into(),
            kind: "claude".into(),
        })
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(checkout))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-placeholder-w3").is_some());
    assert!(
        cx.debug_bounds("sidebar-in-place-w3").is_some(),
        "the project's own checkout is marked in place"
    );
}

#[gpui::test]
fn a_workspace_created_without_a_session_is_drawn_as_a_placeholder_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    assert!(
        cx.debug_bounds("sidebar-placeholder-w1").is_none(),
        "a workspace listed at startup with no session has no row"
    );
    created_without_a_session(&rig, cx);
    assert!(cx.debug_bounds("sidebar-placeholder-w2").is_some());
    rig.shell.read_with(cx, |shell, _| {
        let snapshot = shell.model.snapshot();
        let placeholders = &snapshot.projects[0].hosts[0].placeholders;
        assert_eq!(placeholders.len(), 1);
        assert_eq!(placeholders[0].title, "feat/feat-b");
    });
}

#[gpui::test]
fn the_first_session_replaces_the_placeholder_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    created_without_a_session(&rig, cx);
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(agent("a1", "w2", 3))))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-placeholder-w2").is_none());
    assert!(cx.debug_bounds("sidebar-session-a1").is_some());
}

#[gpui::test]
fn a_workspace_whose_sessions_are_all_gone_has_no_row(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    created_without_a_session(&rig, cx);
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(agent("a1", "w2", 3))))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentGone("a1".into()))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_none());
    assert!(
        cx.debug_bounds("sidebar-placeholder-w2").is_none(),
        "an archived or deleted session leaves no placeholder behind"
    );
}

/// The sample data with an owner on its first project, as a remote project carries one (A10).
struct WithOwner;

impl DataSource for WithOwner {
    fn snapshot(&self) -> ShellSnapshot {
        let mut snapshot = SampleDataSource.snapshot();
        snapshot.projects[0].owner = Some("acme".into());
        snapshot
    }
}

#[gpui::test]
fn a_project_with_an_owner_draws_its_owner_line_and_one_without_does_not(cx: &mut TestAppContext) {
    setup(cx);
    let (_shell, cx) =
        cx.add_window_view(|window, cx| Shell::new(&WithOwner, &SampleTeamsSource, window, cx));
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-project-owner-massorca-rust")
            .is_some(),
        "the project with an owner draws the owner line"
    );
    assert!(
        cx.debug_bounds("sidebar-project-owner-datalake").is_none(),
        "a project without an owner draws no owner line"
    );
}

#[gpui::test]
fn sessions_are_drawn_as_rows_and_clicking_one_selects_it(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let sessions = vec![agent("a1", "w1", 1), agent("a2", "w1", 2)];
    rig.updates
        .send(StoreUpdate::AgentsResync(sessions))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_some());
    assert!(cx.debug_bounds("sidebar-session-a2").is_some());

    click(cx, "sidebar-session-a2");
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a2").is_some());
}

#[gpui::test]
fn a_child_session_is_drawn_under_its_parent(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let child = AgentSession {
        parent_id: Some("a1".into()),
        ..agent("a2", "w1", 2)
    };
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("a1", "w1", 1), child]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_some());
    assert!(cx.debug_bounds("sidebar-session-a2").is_some());
}

#[gpui::test]
fn right_clicking_a_session_row_opens_its_menu(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("a1", "w1", 1)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    let row = cx
        .debug_bounds("sidebar-session-a1")
        .expect("the session row is drawn");
    cx.simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(row.center(), MouseButton::Right, Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("menu-panel").is_some());
}

#[gpui::test]
fn clicking_a_project_row_folds_its_sessions_and_clicking_again_shows_them(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("a1", "w1", 1)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_some());

    click(cx, "sidebar-project-p1");
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_none(), "collapsed");
    assert!(
        cx.debug_bounds("sidebar-project-p1").is_some(),
        "the project row stays"
    );

    click(cx, "sidebar-project-p1");
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-session-a1").is_some(),
        "expanded again"
    );
}

fn paired_host(name: &str) -> HostRecord {
    HostRecord {
        name: name.to_owned(),
        server: "vps-server".to_owned(),
        addresses: vec!["127.0.0.1:1".to_owned()],
        pin: "sha256:test".to_owned(),
        device_id: "device".to_owned(),
        device_name: "desk".to_owned(),
        paired_at_ms: 0,
        ..crate::service::fixtures::base_host_record()
    }
}

/// The tree's session rows of host `vps` as (id, dimmed, state), read from the Sidebar model.
fn host_session_rows(shell: &Shell) -> Vec<(String, bool, crate::model::shell::AgentState)> {
    let SidebarContent::Workspaces { tree, .. } = shell.model.sidebar() else {
        panic!("the workspaces sidebar is shown");
    };
    tree.iter()
        .filter_map(|row| match row {
            TreeRow::Session {
                id,
                dimmed,
                state,
                host: Some(host),
                ..
            } if host == "vps" => Some((id.clone(), *dimmed, *state)),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn a_paired_host_lists_its_sessions_directly_and_keeps_them_unverifiable_when_unreached(
    cx: &mut TestAppContext,
) {
    use crate::model::shell::AgentState;
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::HostsResync(vec![paired_host("vps")]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".into(),
            link: HostLink::Connected {
                server: "vps-server".into(),
                version: "0.0.0-test".into(),
            },
        })
        .expect("the store listens");
    let mut remote_child = agent("r2", "w1", 2);
    remote_child.parent_id = Some("r1".to_owned());
    rig.updates
        .send(StoreUpdate::HostSessions(HostSessionsRead {
            host: "vps".into(),
            request: 1,
            answer: Some(HostAgents {
                sessions: vec![agent("r1", "w1", 1), remote_child],
                workspaces: vec![workspace("w1", "p1", "feat", 1)],
            }),
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-r1").is_some());
    assert!(cx.debug_bounds("sidebar-session-r2").is_some());
    rig.shell.read_with(cx, |shell, _| {
        let rows = host_session_rows(shell);
        assert_eq!(rows.len(), 2);
        assert!(!rows[0].1, "a reached host is not dimmed");
        assert!(!rows[1].1, "child of a reached host is not dimmed");
        let SidebarContent::Workspaces { tree, .. } = shell.model.sidebar() else {
            panic!("the workspaces sidebar is shown");
        };
        for wanted in ["r1", "r2"] {
            let tooltip = tree
                .iter()
                .find_map(|row| match row {
                    TreeRow::Session {
                        id,
                        local,
                        host,
                        tooltip,
                        ..
                    } if id == wanted => {
                        assert!(!*local);
                        assert_eq!(host.as_deref(), Some("vps"));
                        Some(tooltip.clone())
                    }
                    _ => None,
                })
                .expect("remote session row exists");
            let lines = crate::model::session_tooltip::session_tooltip_lines(&tooltip, 0);
            assert!(
                lines.iter().any(|line| line.text == "Host: vps"),
                "hover tooltip for {wanted} must include host name: {lines:?}"
            );
        }
    });

    rig.updates
        .send(StoreUpdate::HostSessions(HostSessionsRead {
            host: "vps".into(),
            request: 2,
            answer: None,
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-session-r1").is_some(),
        "the last known session stays listed while the host is unreached"
    );
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            host_session_rows(shell),
            vec![
                ("r1".to_owned(), true, AgentState::Unreachable),
                ("r2".to_owned(), true, AgentState::Unreachable),
            ],
            "dimmed and unverifiable, never exited"
        );
    });
}

/// Pairs host `vps` and lists its session `r1` as reached, so the Sidebar draws the host's row and session.
fn host_with_session(rig: &Rig, cx: &mut VisualTestContext) {
    rig.updates
        .send(StoreUpdate::HostsResync(vec![paired_host("vps")]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".into(),
            link: HostLink::Connected {
                server: "vps-server".into(),
                version: "0.0.0-test".into(),
            },
        })
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::HostSessions(HostSessionsRead {
            host: "vps".into(),
            request: 1,
            answer: Some(HostAgents {
                sessions: vec![agent("r1", "w1", 1)],
                workspaces: vec![workspace("w1", "p1", "feat", 1)],
            }),
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
}

#[gpui::test]
fn a_click_on_a_paired_hosts_session_opens_it_in_the_canvas_with_its_host(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    host_with_session(&rig, cx);
    click(cx, "sidebar-session-r1");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.open_remote_session(), Some(("vps", "r1")));
        assert!(matches!(shell.model.canvas(), Canvas::Session(_)));
    });
}

#[gpui::test]
fn stop_on_a_paired_hosts_session_reaches_that_host_and_never_this_pcs_service(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    host_with_session(&rig, cx);
    rig.shell.update(cx, |shell, cx| {
        shell.run_remote_session_action("vps", "r1", None, SessionMenuId::Stop, cx)
    });
    cx.run_until_parked();
    let mut commands = Vec::new();
    while let Some(command) = rig.script.next() {
        commands.push(command);
    }
    assert!(
        commands.iter().any(|command| matches!(
            command,
            Command::HostAgentStop { host, session, .. } if host == "vps" && session == "r1"
        )),
        "the stop goes to the host's connection"
    );
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, Command::AgentStop { .. })),
        "This PC's service is never asked to stop a paired host's session"
    );
}

#[gpui::test]
fn the_show_archived_toggle_is_offered_only_once_the_service_offers_archive(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    assert!(
        cx.debug_bounds("sidebar-show-archived").is_none(),
        "no toggle without agent-archive/1"
    );
    rig.updates
        .send(StoreUpdate::AgentArchiveOffered(true))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-show-archived").is_some());
}

#[gpui::test]
fn an_archived_session_is_hidden_until_show_archived_is_clicked(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentArchiveOffered(true))
        .expect("the store listens");
    let mut archived = agent("a1", "w1", 3);
    archived.archived = true;
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(archived)))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-session-a1").is_none(),
        "an archived session is hidden by default"
    );
    click(cx, "sidebar-show-archived");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-session-a1").is_some(),
        "Show archived lists it under its workspace"
    );
}

#[gpui::test]
fn the_show_archived_toggle_is_offered_for_workspace_archive_too(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    assert!(cx.debug_bounds("sidebar-show-archived").is_none());
    rig.updates
        .send(StoreUpdate::WorkspaceArchiveOffered(true))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-show-archived").is_some());
}

#[gpui::test]
fn an_archived_workspace_is_hidden_until_show_archived_is_clicked_and_dims_when_shown(
    cx: &mut TestAppContext,
) {
    use massorca_protocol::methods::workspaces::{Workspace, WorkspaceKind};

    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::WorkspaceArchiveOffered(true))
        .expect("the store listens");
    let mut archived_worktree = workspace("w1", "p1", "fix-login", 1);
    archived_worktree.archived = true;
    let folder = Workspace {
        kind: WorkspaceKind::Folder,
        branch: None,
        archived: true,
        ..workspace("w2", "p1", "notes", 2)
    };
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(archived_worktree))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceKindChosen {
            workspace: "w2".into(),
            kind: "claude".into(),
        })
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(folder))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(agent("a1", "w1", 3))))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-session-a1").is_none(),
        "an archived worktree's session is hidden by default"
    );
    assert!(
        cx.debug_bounds("sidebar-placeholder-w2").is_none(),
        "an archived folder placeholder is hidden by default"
    );

    click(cx, "sidebar-show-archived");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("sidebar-session-a1").is_some());
    assert!(cx.debug_bounds("sidebar-placeholder-w2").is_some());
    assert!(cx.debug_bounds("sidebar-archived-w1").is_some());
    assert!(cx.debug_bounds("sidebar-archived-w2").is_some());

    rig.shell.read_with(cx, |shell, _| {
        let SidebarContent::Workspaces { tree, .. } = shell.model.sidebar() else {
            panic!("workspaces sidebar expected");
        };
        assert!(tree.iter().any(|row| matches!(
            row,
            TreeRow::Session { id, archived: true, .. } if id == "a1"
        )));
        assert!(tree.iter().any(|row| matches!(
            row,
            TreeRow::Placeholder { workspace_id, archived: true, .. } if workspace_id == "w2"
        )));
    });
}

#[gpui::test]
fn a_pinned_workspace_shows_its_badge_without_reordering_rows(cx: &mut TestAppContext) {
    use massorca_protocol::methods::workspaces::{Workspace, WorkspaceKind};

    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let folder = Workspace {
        kind: WorkspaceKind::Folder,
        branch: None,
        pinned: true,
        ..workspace("w2", "p1", "notes", 2)
    };
    let mut worktree = workspace("w3", "p1", "feat-c", 3);
    worktree.pinned = true;
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(folder))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(worktree))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![
            agent("a1", "w1", 1),
            agent("a2", "w2", 2),
            agent("a3", "w3", 3),
        ]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("sidebar-pinned-w1").is_none());
    assert!(cx.debug_bounds("sidebar-pinned-w2").is_some());
    assert!(cx.debug_bounds("sidebar-pinned-w3").is_some());

    rig.shell.read_with(cx, |shell, _| {
        let SidebarContent::Workspaces { tree, .. } = shell.model.sidebar() else {
            panic!("workspaces sidebar expected");
        };
        let order: Vec<&str> = tree
            .iter()
            .filter_map(|row| match row {
                TreeRow::Session { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(order, vec!["a1", "a2", "a3"]);
    });
}

#[gpui::test]
fn workspaces_sessions_keep_agent_icon_and_render_no_team_character_mark(cx: &mut TestAppContext) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("a1", "w1", 1)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("sidebar-session-a1").is_some());
    assert!(
        cx.debug_bounds("sidebar-session-character-a1").is_none(),
        "a Workspaces session must keep AgentIcon instead of TeamCharacterMark"
    );
    assert!(
        cx.debug_bounds("team-character").is_none(),
        "no TeamCharacterMark should be rendered when only Workspaces sessions are shown"
    );
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.session_team_character("a1"), None);
    });
}

#[gpui::test]
fn bot_teams_sessions_render_team_character_marks_for_roles_bots_and_workers(
    cx: &mut TestAppContext,
) {
    use crate::model::sidebar::SessionTeamCharacter;
    use crate::service::fixtures::{base_board, base_board_card, project, team};
    use crate::service::{TeamSwarmRead, TeamsRead};
    use massorca_protocol::methods::tasks::Column as WireColumn;
    use massorca_protocol::methods::teams::{
        Board, BoardColumn, Bot as WireBot, MissionStatus, MissionTask, MissionTaskQueueState,
        MonitorState, SwarmCharacter, SwarmWorker, SwarmWorkerStatus, SystemRoleKind,
        TeamCharacter, TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState, TeamSystemRole,
    };

    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut teams_project = project("pt", "Bot teams");
    teams_project.path = "/ws/bot-teams".into();
    let mut team_folder = workspace("wt", "pt", "t1", 2);
    team_folder.branch = None;
    team_folder.path = "/ws/bot-teams/t1".into();

    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha"), teams_project],
            workspaces: vec![workspace("w1", "p1", "fix-login", 1), team_folder],
        })
        .expect("the store listens");

    let mut team_record = team("t1", "Desarrollo");
    team_record.team.workspaces = true;
    team_record.team.character = TeamCharacter::Triangle;
    team_record.bots = vec![
        WireBot {
            id: "b1".into(),
            team_id: "t1".into(),
            name: "Mara".into(),
            job: "Lead".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: true,
            created_at_ms: 1,
            skills: Vec::new(),
            character: TeamCharacter::Square,
        },
        WireBot {
            id: "b2".into(),
            team_id: "t1".into(),
            name: "Bruno".into(),
            job: "API".into(),
            kind: "codex".into(),
            model: None,
            effort: None,
            lead: false,
            created_at_ms: 2,
            skills: Vec::new(),
            character: TeamCharacter::Circle,
        },
    ];
    team_record.board = Board {
        team_id: "t1".into(),
        columns: vec![BoardColumn {
            column: WireColumn::Running,
            cards: vec![massorca_protocol::methods::teams::BoardCard {
                id: "card-1".into(),
                title: "Build auth".into(),
                bot_id: Some("b1".into()),
                bot: Some("Mara".into()),
                ..base_board_card()
            }],
        }],
        ..base_board()
    };

    let swarm_state = TeamSwarmState {
        team_id: "t1".into(),
        config: TeamSwarmConfig {
            team_id: "t1".into(),
            max_concurrent_workers: 5,
            updated_at_ms: 1,
        },
        system_roles: vec![
            TeamSystemRole {
                id: "t1:coordinator".into(),
                team_id: "t1".into(),
                role: SystemRoleKind::Coordinator,
                character: SwarmCharacter::Triangle,
                kind: "claude".into(),
                model: None,
                effort: None,
                enabled: true,
                created_at_ms: 1,
                updated_at_ms: 1,
            },
            TeamSystemRole {
                id: "t1:monitor".into(),
                team_id: "t1".into(),
                role: SystemRoleKind::Monitor,
                character: SwarmCharacter::Diamond,
                kind: "claude".into(),
                model: None,
                effort: None,
                enabled: true,
                created_at_ms: 1,
                updated_at_ms: 1,
            },
        ],
        monitor_state: MonitorState::Awake,
        missions: vec![TeamMission {
            id: "m1".into(),
            team_id: "t1".into(),
            room_message_id: None,
            title: "Ship auth".into(),
            goal: "Ship auth".into(),
            status: MissionStatus::Active,
            coordinator_session_id: Some("s-coord".into()),
            monitor_state: MonitorState::Awake,
            monitor_last_check_at_ms: None,
            tasks: vec![MissionTask {
                id: "mt1".into(),
                mission_id: "m1".into(),
                team_id: "t1".into(),
                task_id: None,
                bot_id: None,
                bot_name: None,
                worker_id: Some("worker-1".into()),
                worker_name: Some("implementer".into()),
                worker_character: Some(SwarmCharacter::Blob),
                session_id: Some("s-worker".into()),
                role: "Implementer".into(),
                brief: "@alpha fix bug".into(),
                read_only: false,
                queue_state: MissionTaskQueueState::Running,
                queue_position: 1,
                workspace_id: None,
                branch: None,
                bring_back: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            }],
            workers: Vec::new(),
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        }],
        active_workers: vec![SwarmWorker {
            id: "worker-1".into(),
            team_id: "t1".into(),
            mission_id: "m1".into(),
            name: "implementer".into(),
            role: "Implementer".into(),
            brief: "@alpha fix bug".into(),
            character: SwarmCharacter::Blob,
            kind: "claude".into(),
            model: None,
            effort: None,
            read_only: false,
            status: SwarmWorkerStatus::Running,
            task_id: None,
            session_id: Some("s-worker".into()),
            workspace_id: None,
            branch: None,
            bring_back: None,
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        }],
        queue: TeamLaneQueue {
            capacity: 5,
            running_count: 1,
            queued_count: 0,
            running: Vec::new(),
            queued: Vec::new(),
        },
        room_senders: Vec::new(),
    };

    rig.updates
        .send(StoreUpdate::TeamSwarmOffered(true))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
            team: "t1".into(),
            number: 1,
            state: Ok(swarm_state),
        }))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::Teams(TeamsRead {
            number: 1,
            teams: Ok(vec![team_record]),
        }))
        .expect("the store listens");

    let titled = |id: &str, ws: &str, title: &str, ts: i64| AgentSession {
        title: Some(title.into()),
        ..agent(id, ws, ts)
    };
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![
            titled("s-ws", "w1", "Fix login", 1),
            titled("s-bot", "w1", "Build auth", 2),
            titled("s-route", "wt", "Routing a Conference room request", 3),
            titled(
                "s-coord",
                "wt",
                "Coordinator classifying Conference room request",
                4,
            ),
            titled("s-reply", "wt", "Bruno replies in the Conference room", 5),
            titled("s-worker", "wt", "[Implementer] @alpha fix bug", 6),
            titled("s-mon", "wt", "Monitor", 7),
        ]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("sidebar-session-s-ws").is_some());
    assert!(
        cx.debug_bounds("sidebar-session-character-s-ws").is_none(),
        "Workspaces session keeps AgentIcon"
    );
    for (id, selector) in [
        ("s-bot", "sidebar-session-character-s-bot"),
        ("s-route", "sidebar-session-character-s-route"),
        ("s-coord", "sidebar-session-character-s-coord"),
        ("s-reply", "sidebar-session-character-s-reply"),
        ("s-worker", "sidebar-session-character-s-worker"),
        ("s-mon", "sidebar-session-character-s-mon"),
    ] {
        assert!(
            cx.debug_bounds(selector).is_some(),
            "Bot Teams session {id} must render TeamCharacterMark"
        );
    }
    assert!(cx.debug_bounds("team-character").is_some());

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model.session_team_character("s-ws"), None);
        assert_eq!(
            shell.model.session_team_character("s-bot"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Square,
                label: "Mara".into(),
            })
        );
        assert_eq!(
            shell.model.session_team_character("s-route"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Triangle,
                label: "Coordinator".into(),
            })
        );
        assert_eq!(
            shell.model.session_team_character("s-coord"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Triangle,
                label: "Coordinator".into(),
            })
        );
        assert_eq!(
            shell.model.session_team_character("s-reply"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Circle,
                label: "Bruno".into(),
            })
        );
        assert_eq!(
            shell.model.session_team_character("s-worker"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Blob,
                label: "implementer".into(),
            })
        );
        assert_eq!(
            shell.model.session_team_character("s-mon"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Diamond,
                label: "Monitor".into(),
            })
        );
    });
}

#[gpui::test]
fn shared_workspace_and_branch_render_agent_icon_for_manual_session_and_child(
    cx: &mut TestAppContext,
) {
    use crate::model::sidebar::SessionTeamCharacter;
    use crate::service::fixtures::{base_board, base_board_card, project, team};
    use crate::service::{TeamSwarmRead, TeamsRead};
    use massorca_protocol::methods::tasks::Column as WireColumn;
    use massorca_protocol::methods::teams::{
        Board, BoardColumn, Bot as WireBot, MissionStatus, MissionTask, MissionTaskQueueState,
        MonitorState, TeamCharacter, TeamLaneQueue, TeamMission, TeamSwarmConfig, TeamSwarmState,
    };

    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut shared_ws = workspace("w-shared", "p1", "main", 1);
    shared_ws.branch = Some("main".into());
    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![shared_ws],
        })
        .expect("the store listens");

    let mut team_record = team("t1", "Desarrollo");
    team_record.bots = vec![WireBot {
        id: "b2".into(),
        team_id: "t1".into(),
        name: "Bruno".into(),
        job: "API".into(),
        kind: "claude".into(),
        model: None,
        effort: None,
        lead: false,
        created_at_ms: 1,
        skills: Vec::new(),
        character: TeamCharacter::Circle,
    }];
    team_record.board = Board {
        team_id: "t1".into(),
        columns: vec![BoardColumn {
            column: WireColumn::Running,
            cards: vec![massorca_protocol::methods::teams::BoardCard {
                id: "card-shared".into(),
                title: "Build API".into(),
                bot_id: Some("b2".into()),
                bot: Some("Bruno".into()),
                session_id: Some("s-bot-shared".into()),
                workspace_id: Some("w-shared".into()),
                branch: Some("main".into()),
                ..base_board_card()
            }],
        }],
        ..base_board()
    };

    let swarm_state = TeamSwarmState {
        team_id: "t1".into(),
        config: TeamSwarmConfig {
            team_id: "t1".into(),
            max_concurrent_workers: 5,
            updated_at_ms: 1,
        },
        system_roles: Vec::new(),
        monitor_state: MonitorState::Awake,
        missions: vec![TeamMission {
            id: "m1".into(),
            team_id: "t1".into(),
            room_message_id: None,
            title: "Shared mission".into(),
            goal: "Build API".into(),
            status: MissionStatus::Active,
            coordinator_session_id: None,
            monitor_state: MonitorState::Awake,
            monitor_last_check_at_ms: None,
            tasks: vec![MissionTask {
                id: "mt-shared".into(),
                mission_id: "m1".into(),
                team_id: "t1".into(),
                task_id: Some("card-shared".into()),
                bot_id: Some("b2".into()),
                bot_name: Some("Bruno".into()),
                worker_id: None,
                worker_name: None,
                worker_character: None,
                session_id: Some("s-bot-shared".into()),
                role: "API".into(),
                brief: "@alpha build API".into(),
                read_only: false,
                queue_state: MissionTaskQueueState::Running,
                queue_position: 1,
                workspace_id: Some("w-shared".into()),
                branch: Some("main".into()),
                bring_back: None,
                created_at_ms: 1,
                updated_at_ms: 1,
            }],
            workers: Vec::new(),
            created_at_ms: 1,
            updated_at_ms: 1,
            closed_at_ms: None,
        }],
        active_workers: Vec::new(),
        queue: TeamLaneQueue {
            capacity: 5,
            running_count: 1,
            queued_count: 0,
            running: Vec::new(),
            queued: Vec::new(),
        },
        room_senders: Vec::new(),
    };

    rig.updates
        .send(StoreUpdate::TeamSwarmOffered(true))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::TeamSwarm(TeamSwarmRead {
            team: "t1".into(),
            number: 1,
            state: Ok(swarm_state),
        }))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::Teams(TeamsRead {
            number: 1,
            teams: Ok(vec![team_record]),
        }))
        .expect("the store listens");

    let bot_session = AgentSession {
        title: Some("Build API".into()),
        ..agent("s-bot-shared", "w-shared", 1)
    };
    let manual_parent = AgentSession {
        title: Some("explora-el-proyecto...".into()),
        ..agent("s-manual", "w-shared", 2)
    };
    let manual_child = AgentSession {
        title: Some("Explore submodules".into()),
        parent_id: Some("s-manual".into()),
        ..agent("s-manual-child", "w-shared", 3)
    };
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![
            bot_session,
            manual_parent,
            manual_child,
        ]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("sidebar-session-s-bot-shared").is_some());
    assert!(
        cx.debug_bounds("sidebar-session-character-s-bot-shared")
            .is_some(),
        "Bot Teams session matched by session_id must render TeamCharacterMark"
    );
    assert!(cx.debug_bounds("sidebar-session-s-manual").is_some());
    assert!(
        cx.debug_bounds("sidebar-session-character-s-manual")
            .is_none(),
        "manual Workspaces session on shared workspace/branch must keep AgentIcon"
    );
    assert!(cx.debug_bounds("sidebar-session-s-manual-child").is_some());
    assert!(
        cx.debug_bounds("sidebar-session-character-s-manual-child")
            .is_none(),
        "delegated child of manual Workspaces session must keep AgentIcon"
    );

    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.model.session_team_character("s-bot-shared"),
            Some(SessionTeamCharacter {
                character: TeamCharacter::Circle,
                label: "Bruno".into(),
            })
        );
        assert_eq!(shell.model.session_team_character("s-manual"), None);
        assert_eq!(shell.model.session_team_character("s-manual-child"), None);
    });
}

#[gpui::test]
fn remote_parent_and_child_sessions_render_server_icon_without_host_headers(
    cx: &mut TestAppContext,
) {
    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![agent("local-1", "w1", 1)]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("sidebar-row-remote-host-icon").is_none(),
        "local-only sessions must not render the remote host icon"
    );

    rig.updates
        .send(StoreUpdate::HostsResync(vec![paired_host("vps")]))
        .expect("the store listens");
    rig.updates
        .send(StoreUpdate::HostLinkChanged {
            name: "vps".into(),
            link: HostLink::Connected {
                server: "vps-server".into(),
                version: "0.0.0-test".into(),
            },
        })
        .expect("the store listens");
    let mut remote_child = agent("r-child", "w1", 2);
    remote_child.parent_id = Some("r-parent".to_owned());
    rig.updates
        .send(StoreUpdate::HostSessions(HostSessionsRead {
            host: "vps".into(),
            request: 1,
            answer: Some(HostAgents {
                sessions: vec![agent("r-parent", "w1", 1), remote_child],
                workspaces: vec![workspace("w1", "p1", "feat", 1)],
            }),
        }))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("sidebar-row-remote-host-icon").is_some(),
        "remote sessions must render the remote host icon right of the agent icon"
    );
    let parent_bounds = cx
        .debug_bounds("sidebar-session-r-parent")
        .expect("remote parent session is rendered");
    let child_bounds = cx
        .debug_bounds("sidebar-session-r-child")
        .expect("remote child session is rendered");
    assert!(
        child_bounds.top() >= parent_bounds.bottom(),
        "remote child sits directly below its remote parent"
    );
}

#[gpui::test]
fn sidebar_session_row_reflects_teamwork_running_waiting_and_completed_states(
    cx: &mut TestAppContext,
) {
    use crate::model::shell::AgentState;
    use crate::service::TeamworkSnapshot;
    use massorca_protocol::methods::agents::{Activity, ActivityState, Outcome};
    use massorca_protocol::methods::orchestration::{
        DispatchStatus, GateStatus, GateType, OrchestrationMode, OrchestrationRole,
        OrchestrationRun, RunDispatch, RunGate, RunPhase,
    };

    let (rig, cx) = rig(cx, &[("p1", "alpha")]);
    let mut orchestrator = agent("s-orch", "w1", 10);
    orchestrator.activity = Some(Activity {
        state: ActivityState::Done,
        outcome: Some(Outcome::Success),
        at_ms: 10,
        ..crate::service::fixtures::base_activity()
    });
    orchestrator.result = Some("```massorca-checklist\n- [~] Phase 1\n```".to_owned());
    rig.updates
        .send(StoreUpdate::AgentsResync(vec![orchestrator]))
        .expect("the store listens");

    // 1. Active Teamwork run with 0 pending gates -> Running (NOT Waiting).
    let active = TeamworkSnapshot {
        run: OrchestrationRun {
            id: "run-1".to_owned(),
            origin_session_id: Some("s-orch".to_owned()),
            title: "Teamwork".to_owned(),
            project_id: Some("p1".to_owned()),
            base_workspace_id: Some("w1".to_owned()),
            mode: Some(OrchestrationMode::Teamwork),
            phase: Some(RunPhase::Running),
            created_at_ms: 10,
            ..Default::default()
        },
        dispatches: vec![RunDispatch {
            id: "d1".to_owned(),
            run_id: "run-1".to_owned(),
            task_id: None,
            role: OrchestrationRole::Worker,
            session_id: Some("s-worker".to_owned()),
            workspace_id: Some("w1".to_owned()),
            kind: "claude".to_owned(),
            model: None,
            effort: None,
            branch: None,
            status: DispatchStatus::Running,
            attempt: 1,
            prompt_path: "PROMPT.md".to_owned(),
            summary: None,
            error: None,
            last_activity_at_ms: Some(10),
            started_at_ms: 10,
            finished_at_ms: None,
        }],
        ..Default::default()
    };
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![active.clone()]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let row = &shell.model.snapshot().projects[0].hosts[0].sessions[0];
        assert_eq!(row.id, "s-orch");
        assert_eq!(row.state, AgentState::Running);
    });

    // 2. Pending gate -> Waiting.
    let mut gated = active.clone();
    gated.gates.push(RunGate {
        id: "g1".to_owned(),
        run_id: "run-1".to_owned(),
        milestone_id: None,
        task_id: None,
        gate_type: GateType::PlanApproval,
        title: "Approve plan".to_owned(),
        body: "Review plan".to_owned(),
        options: Vec::new(),
        status: GateStatus::Pending,
        decision: None,
        resolved_by: None,
        created_at_ms: 10,
        resolved_at_ms: None,
    });
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![gated]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let row = &shell.model.snapshot().projects[0].hosts[0].sessions[0];
        assert_eq!(row.state, AgentState::Waiting);
    });

    // 3. Completed run clears stale Phase 1 waiting -> Done.
    let mut completed = active;
    completed.run.phase = Some(RunPhase::Completed);
    completed.dispatches[0].status = DispatchStatus::Completed;
    rig.updates
        .send(StoreUpdate::TeamworkRunsResync(vec![completed]))
        .expect("the store listens");
    cx.run_until_parked();
    draw(cx);
    rig.shell.read_with(cx, |shell, _| {
        let row = &shell.model.snapshot().projects[0].hosts[0].sessions[0];
        assert_eq!(row.state, AgentState::Done);
    });
}
