//! `team.message_send`, `team.message_reply` and `team.inbox` over the wire (decisions 0129 and 0257). Only a bot's live
//! agent run sends or reads: a call without a run is refused with its own code, and a token no live run holds with
//! `permission.denied`. Live runs also expand group mentions (`@all`, `@idle`, `@<provider>`, `@worktree`) over the
//! delegation edges deterministically and deduplicated.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use massorca_protocol::methods::agents::{self, AgentHookParams, AgentSession, AgentStopParams};
use massorca_protocol::methods::projects::{self, Project, ProjectAddParams, ProjectKind};
use massorca_protocol::methods::tasks::{self, Task, TaskCreateParams, TaskRef};
use massorca_protocol::methods::team_room::{
    self, MessagePriority, MessageType, TeamInbox, TeamInboxParams, TeamMessageReplyParams,
    TeamMessageSendParams, TeamMessageSent, WorkerOutcome,
};
use massorca_protocol::methods::teams::{
    self, Bot, BotAddParams, Team, TeamCreateParams, TeamDelegateParams, TeamDelegated,
    TeamProject, TeamProjectAddParams, TeamUpdateParams,
};
use massorca_protocol::methods::workspaces::{self, Workspace, WorkspaceRef};
use massorca_protocol::{capabilities, codes};
use serde_json::json;

use super::common::{connect, profile, remote_code, start, stop, temp_home};

fn send(session: Option<&str>, token: Option<&str>) -> TeamMessageSendParams {
    TeamMessageSendParams {
        to: "parent".to_owned(),
        kind: MessageType::WorkerDone,
        priority: MessagePriority::Normal,
        subject: "Lexer".to_owned(),
        body: "Done".to_owned(),
        outcome: Some(WorkerOutcome::Succeeded),
        task: None,
        thread: None,
        reply_to: None,
        session: session.map(str::to_owned),
        agent_token: token.map(str::to_owned),
    }
}

fn write_live_fixture(home: &Path) {
    let dir = profile(home, "default").dir().join("agents").join("kinds");
    fs::create_dir_all(&dir).expect("kinds dir");
    let tokens_dir = home.join("tokens");
    fs::create_dir_all(&tokens_dir).expect("tokens dir");

    let script = if cfg!(windows) {
        let path = dir.join("live-bot.cmd");
        let target = tokens_dir.display();
        let body = format!(
            "@echo off\r\necho %MASSORCA_AGENT_SESSION% %MASSORCA_AGENT_TOKEN%> \"{target}\\run-%MASSORCA_AGENT_SESSION%.txt\"\r\nping -n 30 127.0.0.1 >nul\r\n"
        );
        fs::write(&path, body).expect("write cmd fixture");
        path
    } else {
        let path = dir.join("live-bot.sh");
        let target = tokens_dir.display();
        let body = format!(
            "#!/bin/sh\nprintf '%s %s\\n' \"$MASSORCA_AGENT_SESSION\" \"$MASSORCA_AGENT_TOKEN\" > \"{target}/run-$MASSORCA_AGENT_SESSION.txt\"\nsleep 30\n"
        );
        massorca_process::test_executable::write_executable(&path, &body);
        path
    };

    for (id, name) in [("fakea", "Fake A"), ("fakeb", "Fake B")] {
        let kind = json!({
            "id": id,
            "name": name,
            "program": [script],
            "prompt": { "mode": "argv" },
            "status": {
                "mechanism": "env-command",
                "events": {
                    "start": "idle",
                    "prompt": "working",
                    "stop": "done"
                }
            }
        });
        fs::write(dir.join(format!("{id}.json")), kind.to_string()).expect("write kind json");
    }
}

async fn read_run_token(home: &Path, session: &str) -> String {
    let file = home.join("tokens").join(format!("run-{session}.txt"));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Ok(content) = fs::read_to_string(&file) {
            let mut parts = content.split_whitespace();
            let got_session = parts.next();
            let got_token = parts.next();
            if got_session == Some(session)
                && let Some(token) = got_token
            {
                return token.to_owned();
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for token file {}",
            file.display()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn messages_outside_a_bot_run_are_refused_with_their_own_code() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let sent = client
        .call::<_, TeamMessageSent>(team_room::MESSAGE_SEND, &send(None, None))
        .await
        .expect_err("no run");
    assert_eq!(remote_code(&sent), codes::TEAM_MESSAGE_NOT_A_BOT);
    let replied = client
        .call::<_, TeamMessageSent>(
            team_room::MESSAGE_REPLY,
            &TeamMessageReplyParams {
                message: "m1".to_owned(),
                body: "Thanks".to_owned(),
                kind: None,
                priority: MessagePriority::Normal,
                session: Some("session-1".to_owned()),
                agent_token: None,
            },
        )
        .await
        .expect_err("no token");
    assert_eq!(remote_code(&replied), codes::TEAM_MESSAGE_NOT_A_BOT);
    let inbox = client
        .call::<_, TeamInbox>(
            team_room::INBOX,
            &TeamInboxParams {
                mark_read: false,
                session: None,
                agent_token: None,
            },
        )
        .await
        .expect_err("no run");
    assert_eq!(remote_code(&inbox), codes::TEAM_MESSAGE_NOT_A_BOT);

    stop(running).await;
}

#[tokio::test]
async fn a_run_token_no_live_run_holds_cannot_send_or_read() {
    let home = temp_home();
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let sent = client
        .call::<_, TeamMessageSent>(
            team_room::MESSAGE_SEND,
            &send(Some("no-such-session"), Some("token")),
        )
        .await
        .expect_err("no live run");
    assert_eq!(remote_code(&sent), codes::PERMISSION_DENIED);
    let inbox = client
        .call::<_, TeamInbox>(
            team_room::INBOX,
            &TeamInboxParams {
                mark_read: true,
                session: Some("no-such-session".to_owned()),
                agent_token: Some("token".to_owned()),
            },
        )
        .await
        .expect_err("no live run");
    assert_eq!(remote_code(&inbox), codes::PERMISSION_DENIED);

    stop(running).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn group_mentions_expand_over_live_service_wire_with_deduplication() {
    let home = temp_home();
    massorca_profile::create_root(&profile(home.path(), "default")).expect("profile root");
    write_live_fixture(home.path());

    let repo = home.path().join("repo");
    fs::create_dir_all(&repo).expect("repo dir");
    let git = |args: &[&str]| {
        let status = massorca_process::command("git")
            .args(args)
            .current_dir(&repo)
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "user.email", "t@example.invalid"]);
    git(&["config", "commit.gpgsign", "false"]);
    git(&["commit", "--allow-empty", "-m", "init"]);

    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let ws_root = home.path().join("ws");
    let project: Project = client
        .call(
            projects::ADD,
            &ProjectAddParams {
                path: repo.to_string_lossy().into_owned(),
                name: Some("repo".to_owned()),
                kind: Some(ProjectKind::Git),
                workspaces_root: Some(ws_root.to_string_lossy().into_owned()),
                icon: None,
            },
        )
        .await
        .expect("project.add");

    let team: Team = client
        .call(
            teams::CREATE,
            &TeamCreateParams {
                name: "alpha".to_owned(),
                purpose: None,
                character: None,
                access: None,
                workspaces: None,
            },
        )
        .await
        .expect("team.create");
    let _: Team = client
        .call(
            teams::UPDATE,
            &TeamUpdateParams {
                team: team.id.clone(),
                name: None,
                purpose: None,
                character: None,
                access: None,
                workspaces: Some(true),
            },
        )
        .await
        .expect("team.update");
    let _: TeamProject = client
        .call(
            teams::PROJECT_ADD,
            &TeamProjectAddParams {
                team: team.id.clone(),
                name: "repo".to_owned(),
                goal: None,
                brief: None,
                source_project: Some(project.id.clone()),
                code_source: None,
            },
        )
        .await
        .expect("team.project_add");

    let lead: Bot = client
        .call(
            teams::BOT_ADD,
            &BotAddParams {
                team: team.id.clone(),
                name: "mara".to_owned(),
                job: "Lead".to_owned(),
                kind: "fakea".to_owned(),
                model: None,
                effort: None,
                lead: true,
                skills: Vec::new(),
            },
        )
        .await
        .expect("lead bot");
    let worker_a: Bot = client
        .call(
            teams::BOT_ADD,
            &BotAddParams {
                team: team.id.clone(),
                name: "jun".to_owned(),
                job: "Lexer".to_owned(),
                kind: "fakea".to_owned(),
                model: None,
                effort: None,
                lead: false,
                skills: Vec::new(),
            },
        )
        .await
        .expect("worker a");
    let worker_b: Bot = client
        .call(
            teams::BOT_ADD,
            &BotAddParams {
                team: team.id.clone(),
                name: "sora".to_owned(),
                job: "Parser".to_owned(),
                kind: "fakeb".to_owned(),
                model: None,
                effort: None,
                lead: false,
                skills: Vec::new(),
            },
        )
        .await
        .expect("worker b");

    let created: Task = client
        .call(
            tasks::CREATE,
            &TaskCreateParams {
                team: team.id.clone(),
                title: "Coordinate".to_owned(),
                body: None,
                bot: Some(lead.id.clone()),
                project: Some("repo".to_owned()),
                origin: None,
            },
        )
        .await
        .expect("task.create");
    let parent_task: Task = client
        .call(tasks::START, &TaskRef { task: created.id })
        .await
        .expect("task.start");
    let parent_session = parent_task.session_id.clone().expect("parent session");
    let parent_token = read_run_token(home.path(), &parent_session).await;

    let c1: TeamDelegated = client
        .call(
            teams::DELEGATE,
            &TeamDelegateParams {
                bot: Some(worker_a.id.clone()),
                text: "Read lexer".to_owned(),
                team: None,
                read_only: false,
                session: Some(parent_session.clone()),
                agent_token: Some(parent_token.clone()),
                request_id: None,
                auto: false,
            },
        )
        .await
        .expect("delegate c1");
    let c1_session = c1.task.session_id.clone().expect("c1 session");
    let c1_token = read_run_token(home.path(), &c1_session).await;

    let c2: TeamDelegated = client
        .call(
            teams::DELEGATE,
            &TeamDelegateParams {
                bot: Some(worker_b.id.clone()),
                text: "Build parser".to_owned(),
                team: None,
                read_only: false,
                session: Some(parent_session.clone()),
                agent_token: Some(parent_token.clone()),
                request_id: None,
                auto: false,
            },
        )
        .await
        .expect("delegate c2");
    let c2_session = c2.task.session_id.clone().expect("c2 session");
    let c2_token = read_run_token(home.path(), &c2_session).await;

    // Transition c1 to Idle and c2 to Working.
    let _: serde_json::Value = client
        .call(
            agents::HOOK,
            &AgentHookParams {
                session: c1_session.clone(),
                token: c1_token.clone(),
                event: "start".to_owned(),
                payload: None,
            },
        )
        .await
        .expect("hook c1 idle");
    let _: serde_json::Value = client
        .call(
            agents::HOOK,
            &AgentHookParams {
                session: c2_session.clone(),
                token: c2_token.clone(),
                event: "prompt".to_owned(),
                payload: None,
            },
        )
        .await
        .expect("hook c2 working");

    let c1_ws: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: c1.task.workspace_id.clone().expect("c1 workspace"),
            },
        )
        .await
        .expect("workspace.show c1");
    let c2_ws: Workspace = client
        .call(
            workspaces::SHOW,
            &WorkspaceRef {
                workspace: c2.task.workspace_id.clone().expect("c2 workspace"),
            },
        )
        .await
        .expect("workspace.show c2");

    let send_group = |to: &str, subject: &str| {
        let params = TeamMessageSendParams {
            to: to.to_owned(),
            kind: MessageType::Status,
            priority: MessagePriority::Normal,
            subject: subject.to_owned(),
            body: format!("Body {subject}"),
            outcome: None,
            task: None,
            thread: None,
            reply_to: None,
            session: Some(parent_session.clone()),
            agent_token: Some(parent_token.clone()),
        };
        let client = &client;
        async move {
            client
                .call::<_, TeamMessageSent>(team_room::MESSAGE_SEND, &params)
                .await
        }
    };

    let all_sent = send_group("@all", "All").await.expect("@all");
    assert_eq!(all_sent.message.to_task, c1.task.id);
    send_group("@idle", "Idle").await.expect("@idle");
    send_group("@fakeb", "Fakeb").await.expect("@fakeb");
    send_group(&format!("@worktree:{}", c1_ws.name), "Child1WT")
        .await
        .expect("@worktree:c1");
    send_group(&format!("@worktree:{}", c2_ws.name), "Child2WT")
        .await
        .expect("@worktree:c2");
    send_group("@fakea,@idle", "Dedup").await.expect("dedup");

    let c1_inbox: TeamInbox = client
        .call(
            team_room::INBOX,
            &TeamInboxParams {
                mark_read: true,
                session: Some(c1_session.clone()),
                agent_token: Some(c1_token),
            },
        )
        .await
        .expect("c1 inbox");
    let c1_subjects: Vec<&str> = c1_inbox
        .messages
        .iter()
        .map(|m| m.subject.as_str())
        .collect();
    assert_eq!(c1_subjects, vec!["All", "Idle", "Child1WT", "Dedup"]);

    let c2_inbox: TeamInbox = client
        .call(
            team_room::INBOX,
            &TeamInboxParams {
                mark_read: true,
                session: Some(c2_session.clone()),
                agent_token: Some(c2_token),
            },
        )
        .await
        .expect("c2 inbox");
    let c2_subjects: Vec<&str> = c2_inbox
        .messages
        .iter()
        .map(|m| m.subject.as_str())
        .collect();
    assert_eq!(c2_subjects, vec!["All", "Fakeb", "Child2WT"]);

    for session in [c1_session, c2_session, parent_session] {
        let _: AgentSession = client
            .call(
                agents::STOP,
                &AgentStopParams {
                    session,
                    force: true,
                },
            )
            .await
            .expect("stop run");
    }
    stop(running).await;
}

#[test]
fn the_messages_capability_is_named_in_the_protocol() {
    assert_eq!(capabilities::TEAM_MESSAGES, "team-messages/1");
}
