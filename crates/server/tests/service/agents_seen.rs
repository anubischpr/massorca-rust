//! Seen state of an agent's attention states (inventory STAT-19): `agent.mark_seen` marks the latest `waiting` or `done`
//! as seen in the service's one status store and announces it on the same change topics, and a new attention state is
//! unseen again. No agent is started: the session is written to the store directly, as an ended run.

use massorca_core_store::{
    AgentSessionRow, ProjectKind, ProjectRow, RunExit, RunExitReason, RunMode, Store,
    StoredActivity, WorkspaceKind, WorkspaceRow, WorkspaceState, new_id, now_ms,
};
use massorca_protocol::methods::agents::{
    self, ActivityState, AgentSession, AgentSessionRef, AgentWatchEvent, AgentWatchParams,
};

use super::common::{connect, profile, start, stop, temp_home};

fn done_at(at: i64) -> StoredActivity {
    StoredActivity {
        state: "done".to_owned(),
        outcome: Some("success".to_owned()),
        source: "hook".to_owned(),
        at,
        seen_at: None,
    }
}

/// A project, a workspace and one ended session whose last turn is `done`.
fn seed(store: &Store) -> String {
    let project = ProjectRow {
        id: new_id(),
        kind: ProjectKind::Folder,
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        name: "app".to_owned(),
        workspaces_root: "/work/app-workspaces".to_owned(),
        base_ref: None,
        icon: None,
        added_at: now_ms(),
    };
    store.insert_project(&project).expect("project");
    let workspace = WorkspaceRow {
        in_place: false,
        id: new_id(),
        project_id: project.id,
        kind: WorkspaceKind::Folder,
        name: "main".to_owned(),
        path: "/work/app".to_owned(),
        path_key: "/work/app".to_owned(),
        branch: None,
        base_ref: None,
        created_branch: false,
        state: WorkspaceState::Ready,
        request_id: None,
        created_at: now_ms(),
        comment: None,
        name_generated: false,
    };
    store.insert_workspace(&workspace).expect("workspace");
    let row = AgentSessionRow {
        id: new_id(),
        kind: "fake".to_owned(),
        workspace_id: workspace.id,
        parent_id: None,
        title: None,
        read_only: true,
        agent_ref: None,
        terminal_id: None,
        request_id: None,
        created_at: now_ms(),
        exit: Some(RunExit {
            code: Some(0),
            signal: None,
            reason: RunExitReason::Exited,
            at: now_ms(),
        }),
        activity: Some(done_at(now_ms())),
        result: None,
        brought_back_at: None,
        holds_secrets: false,
        mode: RunMode::default(),
        pending_permission_mode: None,
        retained: false,
        released_at: None,
        unlisted: false,
        side_question_of: None,
    };
    store.insert_agent_session(&row).expect("session");
    row.id
}

fn seen_at(session: &AgentSession) -> Option<i64> {
    session
        .activity
        .as_ref()
        .and_then(|activity| activity.seen_at_ms)
}

#[tokio::test(flavor = "multi_thread")]
async fn marking_seen_is_stored_and_announced_and_a_new_attention_state_is_unseen() {
    let home = temp_home();
    let running = start(home.path(), "server").await;
    let store = Store::open(profile(home.path(), "server").store_path()).expect("the store");
    let id = seed(&store);
    let watcher = connect(home.path(), "server").await;
    let other = connect(home.path(), "server").await;
    let by_ref = AgentSessionRef {
        session: id.clone(),
    };

    let shown: AgentSession = other.call(agents::SHOW, &by_ref).await.expect("agent.show");
    assert_eq!(
        shown.activity.as_ref().map(|a| a.state),
        Some(ActivityState::Done)
    );
    assert_eq!(seen_at(&shown), None, "a done nobody marked is unseen");

    let mut watch = watcher
        .agent_watch(&AgentWatchParams {
            workspace: None,
            session: Some(id.clone()),
        })
        .await
        .expect("agent.watch opens");
    let first = watch
        .next()
        .await
        .expect("a snapshot")
        .expect("not an error");
    assert!(matches!(
        serde_json::from_value(first).expect("a watch item"),
        AgentWatchEvent::Snapshot { .. }
    ));
    let mut events = watcher.subscribe_events().await.expect("events open");

    let marked = other
        .agent_mark_seen(&id, None)
        .await
        .expect("agent.mark_seen");
    let at = seen_at(&marked).expect("the reply is seen");

    let item = watch.next().await.expect("a change").expect("not an error");
    let AgentWatchEvent::Changed { session } =
        serde_json::from_value(item.clone()).expect("a watch item")
    else {
        panic!("expected a change, got {item}");
    };
    assert_eq!(
        seen_at(&session),
        Some(at),
        "every watcher learns it was seen"
    );
    let event = loop {
        let item = events
            .next()
            .await
            .expect("an event")
            .expect("not an error");
        if item["topic"] == "agent.changed" {
            break item;
        }
    };
    assert_eq!(event["id"], id.as_str());

    let again = other
        .agent_mark_seen(&id, None)
        .await
        .expect("a second mark answers");
    assert_eq!(seen_at(&again), Some(at), "the first mark stays");

    let first_at = marked.activity.as_ref().expect("an activity").at_ms;
    // The store is the one source: a newer done written there is unseen for every reader.
    store
        .set_agent_session_status(&id, Some(&done_at(first_at + 1)), None, None)
        .expect("a new done");
    let shown: AgentSession = other.call(agents::SHOW, &by_ref).await.expect("agent.show");
    assert_eq!(seen_at(&shown), None, "a new attention state is unseen");

    // A late mark for the done a client showed earlier leaves the newer one unseen.
    let late = other
        .agent_mark_seen(&id, Some(first_at))
        .await
        .expect("a late mark answers");
    assert_eq!(seen_at(&late), None, "the newer done stays unseen");
    let current = other
        .agent_mark_seen(&id, Some(first_at + 1))
        .await
        .expect("a mark for the shown done");
    assert!(seen_at(&current).is_some());

    drop((watch, events, watcher, other));
    stop(running).await;
}

#[tokio::test]
async fn agent_forget_cascades_descendants_stops_running_and_closes_terminals() {
    use massorca_protocol::codes;
    use massorca_protocol::methods::agents::{AgentForgetParams, AgentForgotten};
    use massorca_protocol::methods::terminals::{
        self, Terminal, TerminalCreateParams, TerminalRef,
    };
    use std::collections::{BTreeMap, BTreeSet};

    let home = temp_home();
    let work_dir = home.path().join("work");
    std::fs::create_dir_all(&work_dir).expect("work dir");
    let running = start(home.path(), "default").await;
    let client = connect(home.path(), "default").await;

    let project: massorca_protocol::methods::projects::Project = client
        .call(
            massorca_protocol::methods::projects::ADD,
            &massorca_protocol::methods::projects::ProjectAddParams {
                path: work_dir.to_string_lossy().into_owned(),
                name: Some("cascade".to_owned()),
                kind: Some(massorca_protocol::methods::projects::ProjectKind::Folder),
                workspaces_root: None,
                icon: None,
            },
        )
        .await
        .expect("add project");
    let ws: massorca_protocol::methods::workspaces::Workspace = client
        .call(
            massorca_protocol::methods::workspaces::CREATE,
            &massorca_protocol::methods::workspaces::WorkspaceCreateParams {
                project: project.id.clone(),
                name: "main".to_owned(),
                in_place: true,
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: None,
                startup_agent: None,
                no_setup: true,
                unique_name: false,
                name_generated: false,
            },
        )
        .await
        .expect("create workspace");

    let create_term = |title: &str| {
        let c = &client;
        let ws_id = ws.id.clone();
        let t = title.to_owned();
        async move {
            c.call::<_, Terminal>(
                terminals::CREATE,
                &TerminalCreateParams {
                    workspace: ws_id,
                    shell: None,
                    cwd: None,
                    env: BTreeMap::new(),
                    cols: Some(80),
                    rows: Some(24),
                    title: Some(t),
                    request_id: None,
                    include_secrets: false,
                },
            )
            .await
            .expect("create terminal")
        }
    };

    let p_term = create_term("parent").await;
    let c_term = create_term("child").await;
    let g_term = create_term("grandchild").await;
    let _: Terminal = client
        .call(
            terminals::KILL,
            &massorca_protocol::methods::terminals::TerminalKillParams {
                terminal: p_term.id.clone(),
                force: true,
            },
        )
        .await
        .expect("kill parent term");

    let store = Store::open(profile(home.path(), "default").store_path()).expect("store");
    let make_row =
        |id: &str, parent_id: Option<&str>, term_id: &str, exited: bool| AgentSessionRow {
            id: id.to_owned(),
            kind: "fake".to_owned(),
            workspace_id: ws.id.clone(),
            parent_id: parent_id.map(str::to_owned),
            title: None,
            read_only: parent_id.is_some(),
            agent_ref: None,
            terminal_id: Some(term_id.to_owned()),
            request_id: None,
            created_at: now_ms(),
            exit: exited.then(|| RunExit {
                code: Some(0),
                signal: None,
                reason: RunExitReason::Exited,
                at: now_ms(),
            }),
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
    store
        .insert_agent_session(&make_row("p-cascade", None, &p_term.id, true))
        .unwrap();
    store
        .insert_agent_session(&make_row("c-cascade", Some("p-cascade"), &c_term.id, false))
        .unwrap();
    store
        .insert_agent_session(&make_row("g-cascade", Some("c-cascade"), &g_term.id, false))
        .unwrap();

    let mut events = client
        .subscribe(
            massorca_protocol::methods::events::SUBSCRIBE,
            &serde_json::json!({}),
        )
        .await
        .expect("events.subscribe");

    let forget_params = |stop_if_running| AgentForgetParams {
        session: "p-cascade".to_owned(),
        remove_workspace: false,
        force: false,
        discard_ignored: false,
        expect_dirty: None,
        allow_failed_archive: false,
        stop_if_running,
    };

    // Without stop_if_running, a running descendant refuses before deleting anything.
    let err = client
        .call::<_, AgentForgotten>(agents::FORGET, &forget_params(false))
        .await
        .expect_err("running descendant must refuse");
    let body = match err {
        massorca_client::ClientError::Remote(body) => body,
        other => panic!("expected remote error, got {other:?}"),
    };
    assert_eq!(body.code, codes::AGENT_BUSY);
    assert!(store.get_agent_session("p-cascade").unwrap().is_some());
    assert!(store.get_agent_session("c-cascade").unwrap().is_some());
    assert!(store.get_agent_session("g-cascade").unwrap().is_some());

    // With stop_if_running, running descendants stop, all rows & terminals are removed, and events fire.
    let forgotten: AgentForgotten = client
        .call(agents::FORGET, &forget_params(true))
        .await
        .expect("cascade forget succeeds");
    assert_eq!(forgotten.session.id, "p-cascade");
    assert!(store.get_agent_session("p-cascade").unwrap().is_none());
    assert!(store.get_agent_session("c-cascade").unwrap().is_none());
    assert!(store.get_agent_session("g-cascade").unwrap().is_none());

    for term_id in [&p_term.id, &c_term.id, &g_term.id] {
        let err = client
            .call::<_, massorca_protocol::methods::terminals::TerminalDetails>(
                terminals::SHOW,
                &TerminalRef {
                    terminal: term_id.clone(),
                },
            )
            .await
            .expect_err("terminal should be closed");
        let code = match err {
            massorca_client::ClientError::Remote(body) => body.code,
            other => panic!("expected remote error, got {other:?}"),
        };
        assert_eq!(code, codes::TERMINAL_NOT_FOUND);
    }

    let mut changed_ids = BTreeSet::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while changed_ids.len() < 3 && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(item))) =
            tokio::time::timeout(std::time::Duration::from_millis(500), events.next()).await
            && item["topic"] == "agent.changed"
            && let Some(id) = item["id"].as_str()
            && matches!(id, "p-cascade" | "c-cascade" | "g-cascade")
        {
            changed_ids.insert(id.to_owned());
        }
    }
    assert_eq!(
        changed_ids,
        BTreeSet::from([
            "g-cascade".to_owned(),
            "c-cascade".to_owned(),
            "p-cascade".to_owned(),
        ])
    );

    drop(events);
    drop(client);
    stop(running).await;
}
