use gpui::{TestAppContext, VisualTestContext};
use massorca_protocol::methods::agents::{Activity, ActivitySource, ActivityState, PackageState};
use massorca_protocol::methods::chat::{
    Approval, ApprovalDecision, ApprovalState, ChatCursor, ChatEvent, ChatItem, ChatItemBody,
    ChatSnapshot, RunType,
};
use massorca_protocol::methods::hosted_services::ServiceList;
use massorca_protocol::methods::tasks::{CardState, Column, Task, TaskOrigin};
use massorca_protocol::methods::teams::{Board, Team, TeamAccess, TeamCharacter};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_ui::{Appearance, Theme};

use super::service_tests::{Rig, click, draw, rig};
use super::tasks::TASKS_START;
use crate::model::canvas::Canvas;
use crate::model::navigation::Page;
use crate::model::tasks::{TaskSourceFilter, TasksCreateMode};
use crate::service::fixtures::{agent, agent_kind, base_chat_item, project, workspace};
use crate::service::{
    ChatCommand, Command, ServicesCommand, StoreUpdate, TaskCommand, TeamCommand, TeamRecord,
};

fn open_tasks_page(rig: &mut Rig, cx: &mut VisualTestContext) {
    click(cx, "rail-tasks");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(shell.model().canvas(), Canvas::Page(Page::Tasks));
    });
    reply_to_tasks_refresh(&mut rig.script, cx);
}

fn reply_to_tasks_refresh(script: &mut crate::service::Script, cx: &mut VisualTestContext) {
    for _ in 0..8 {
        let mut progressed = false;
        while let Some(cmd) = script.next() {
            progressed = true;
            match cmd {
                Command::Tasks(TaskCommand::ListTasks { reply, .. }) => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Tasks(TaskCommand::ListOrchestrationRuns { reply }) => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::Tasks(TaskCommand::ProviderStatus { reply }) => {
                    let _ = reply.send(Ok(Vec::new()));
                }
                Command::HostedServices {
                    command: ServicesCommand::Status { reply },
                    ..
                } => {
                    let _ = reply.send(Ok(ServiceList {
                        services: Vec::new(),
                    }));
                }
                _ => {}
            }
        }
        cx.run_until_parked();
        if !progressed && script.next().is_none() {
            break;
        }
    }
    draw(cx);
}

#[gpui::test]
fn tasks_page_replaces_placeholder_in_dark_and_light_themes(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_tasks_page(&mut rig, cx);

    assert!(cx.debug_bounds("tasks-page").is_some());
    assert!(cx.debug_bounds("tasks-composer-section").is_some());
    assert!(cx.debug_bounds("tasks-open-section").is_some());

    cx.update(|_, cx| Theme::set(Appearance::Light, cx));
    draw(cx);
    assert!(cx.debug_bounds("tasks-page").is_some());
    assert!(cx.debug_bounds("tasks-composer-section").is_some());
}

#[gpui::test]
fn waiting_session_over_30_minutes_stays_in_approvals_and_review_answers_approval(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    let now_ms = crate::model::usage::now_ms();
    let five_hours_ago = now_ms - (5 * 60 * 60 * 1000);

    let mut waiting_session = agent("s-wait", "w1", 1);
    waiting_session.run = RunType::Chat;
    waiting_session.title = Some("Needs cargo check approval".to_owned());
    waiting_session.execution.state = TerminalState::Live;
    waiting_session.activity = Some(Activity {
        state: ActivityState::Waiting,
        outcome: None,
        source: ActivitySource::Hook,
        at_ms: five_hours_ago,
        seen_at_ms: None,
    });

    let approval_item = ChatItem {
        id: "ap-1".to_owned(),
        position: 1,
        seq: 1,
        at_ms: five_hours_ago,
        body: ChatItemBody::Approval(Approval {
            request_id: "req-1".to_owned(),
            tool: "Bash".to_owned(),
            input_summary: "cargo check --workspace".to_owned(),
            truncated: false,
            tool_use_id: None,
            can_always: false,
            suggestions: Vec::new(),
            state: ApprovalState::Pending,
            scope: None,
            settled_at_ms: None,
        }),
        ..base_chat_item()
    };

    rig.updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![workspace("w1", "p1", "fix-tests", 1)],
        })
        .unwrap();
    rig.updates
        .send(StoreUpdate::AgentChanged(Box::new(waiting_session)))
        .unwrap();
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s-wait".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    epoch: "e1".to_owned(),
                    seq: 1,
                },
                items: vec![approval_item],
                has_older: false,
                latest_turn: None,
                activity: None,
            })),
        })
        .unwrap();
    cx.run_until_parked();

    open_tasks_page(&mut rig, cx);

    assert!(
        cx.debug_bounds("tasks-approvals-section").is_some(),
        "waiting session older than 30 minutes stays visible in Needs your approval (STAT-15)"
    );

    click(cx, "button:tasks-approval-review-0");
    draw(cx);
    assert!(
        cx.debug_bounds("tasks-review-drawer-0").is_some(),
        "clicking Review opens the inline approval review card"
    );

    // Clicking Approve inside approval_card triggers agent.chat.approval.answer (`ChatCommand::Answer`).
    click(cx, "button:tasks-review-approval-0-Approve");

    let mut answered = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Chat(ChatCommand::Answer { params, reply }) = cmd {
            let _ = reply.send(Err(crate::service::Refusal::unavailable("scripted")));
            answered = Some(params);
            break;
        }
    }
    let params = answered.expect("Approve emits agent.chat.approval.answer");
    assert_eq!(params.session, "s-wait");
    assert_eq!(params.request_id, "req-1");
    assert_eq!(params.decision, ApprovalDecision::Allow);

    // Go to session navigates directly to the waiting session.
    click(cx, "button:tasks-approval-open-0");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.model().snapshot().active_session.as_deref(),
            Some("s-wait")
        );
        assert!(matches!(shell.model().canvas(), Canvas::Session(_)));
    });
}

#[gpui::test]
fn bot_teams_composer_creates_and_starts_task_via_rpcs(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[]);
    let team = TeamRecord {
        team: Team {
            id: "team-1".to_owned(),
            name: "Platform".to_owned(),
            purpose: "Core".to_owned(),
            character: TeamCharacter::Triangle,
            access: TeamAccess::Full,
            workspaces: false,
            created_at_ms: 1,
        },
        board: Board {
            team_id: "team-1".to_owned(),
            project_id: None,
            columns: Vec::new(),
        },
        bots: Vec::new(),
        projects: Vec::new(),
        routines: Vec::new(),
    };
    rig.updates
        .send(StoreUpdate::Teams(crate::service::TeamsRead {
            number: 1,
            teams: Ok(vec![team]),
        }))
        .unwrap();
    cx.run_until_parked();

    open_tasks_page(&mut rig, cx);

    // Switch to Bot Teams composer mode.
    rig.shell.update(cx, |shell, cx| {
        shell.set_tasks_mode(TasksCreateMode::BotTeams, cx);
    });
    draw(cx);

    let bot_composer = rig
        .shell
        .read_with(cx, |shell, _| shell.tasks_bot_composer_for_test().clone());
    bot_composer.update_in(cx, |composer, window, cx| composer.focus(window, cx));
    cx.run_until_parked();
    cx.simulate_input("Ship Tasks page verification");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let mut create_call = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Tasks(TaskCommand::CreateTask { params, reply }) = cmd {
            create_call = Some((params, reply));
            break;
        }
    }
    let (params, reply) = create_call.expect("Bot Teams composer sends task.create");
    assert_eq!(params.team, "team-1");
    assert_eq!(params.title, "Ship Tasks page verification");

    let created_task = Task {
        id: "task-created-1".to_owned(),
        team_id: "team-1".to_owned(),
        project_id: None,
        bot_id: None,
        title: "Ship Tasks page verification".to_owned(),
        body: String::new(),
        origin: TaskOrigin::Cli,
        session_id: None,
        outcome: None,
        error: None,
        error_code: None,
        workspace_id: None,
        branch: None,
        column: Column::Open,
        state: CardState::NotStarted,
        last_known: false,
        created_at_ms: 100,
        updated_at_ms: 100,
    };
    let _ = reply.send(Ok(created_task.clone()));
    cx.run_until_parked();

    // Since "Start now" is selected by default, `task.start` follows `task.create`.
    let mut start_task_id = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Team(TeamCommand::TaskStart { task, reply }) = cmd {
            let mut running = created_task.clone();
            running.column = Column::Running;
            running.state = CardState::Working;
            let _ = reply.send(Ok(running));
            start_task_id = Some(task);
            break;
        }
    }
    assert_eq!(start_task_id.as_deref(), Some("task-created-1"));
}

#[gpui::test]
fn workspaces_composer_creates_workspace_and_starts_session(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    rig.updates
        .send(StoreUpdate::AgentKindsResync(vec![agent_kind(
            "claude",
            "Claude",
            PackageState::Enabled,
        )]))
        .unwrap();
    rig.updates
        .send(StoreUpdate::AgentChatOffered(true))
        .unwrap();
    cx.run_until_parked();

    open_tasks_page(&mut rig, cx);

    let ws_composer = rig
        .shell
        .update(cx, |shell, cx| shell.start_composer(TASKS_START, cx));
    ws_composer.update_in(cx, |composer, window, cx| composer.focus(window, cx));
    cx.run_until_parked();
    cx.simulate_input("Investigate latency regression");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let mut created = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Create { params, reply } = cmd {
            created = Some((params, reply));
            break;
        }
    }
    let (create_params, reply) = created.expect("Workspaces composer calls workspace.create");
    assert_eq!(create_params.project, "p1");
    let _ = reply.send(Ok(workspace("w-new", "p1", "investigate-latency", 5)));
    cx.run_until_parked();

    let mut started_ws = None;
    while let Some(cmd) = rig.script.next() {
        match cmd {
            Command::Chat(ChatCommand::Start { params, reply })
            | Command::AgentStart { params, reply } => {
                started_ws = params.workspace;
                let _ = reply.send(Err(crate::service::Refusal::unavailable("scripted")));
                break;
            }
            _ => {}
        }
    }
    assert_eq!(started_ws.as_deref(), Some("w-new"));
}

#[gpui::test]
fn source_picker_switches_between_sources_and_external_trackers(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx, &[("p1", "alpha")]);
    open_tasks_page(&mut rig, cx);

    assert!(cx.debug_bounds("tasks-source-picker").is_some());
    // Index 3 in TaskSourceFilter::ALL is GitHub.
    click(cx, "button:tasks-source-3");
    rig.shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.tasks_source_filter_for_test(),
            TaskSourceFilter::GitHub
        );
    });
}
