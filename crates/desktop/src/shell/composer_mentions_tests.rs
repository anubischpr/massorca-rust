//! Integration tests for `@` mention menu & typed chips in Start Page and Session composers (AG-37).

use super::*;
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::teams::UnavailableTeams;
use crate::service::fixtures::{agent, agent_kind, project, workspace};
use crate::service::{Command as BridgeCommand, ConnectionState, FileCommand, Script, StoreUpdate};
use gpui::{AppContext, Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::agents::PackageState;
use massorca_protocol::methods::chat::RunType;
use massorca_protocol::methods::files::{FileEntry, FileKind, FileList, FileMatch, FileSearch};
use massorca_ui::components::agent_icon::AgentKind as UiAgentKind;
use massorca_ui::components::composer::MentionKind;
use massorca_ui::{Appearance, Theme};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct Rig {
    shell: Entity<Shell>,
    _updates: UnboundedSender<StoreUpdate>,
    script: Script,
}

fn setup(cx: &mut TestAppContext) {
    cx.update(|cx| {
        Theme::set(Appearance::Dark, cx);
        bind_keys(cx);
    });
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn drain_file_commands(script: &mut Script, files: &[&str]) -> (usize, Vec<String>) {
    let mut lists = 0usize;
    let mut searches = Vec::new();
    while let Some(cmd) = script.next() {
        if let BridgeCommand::Files(file_cmd) = cmd {
            match file_cmd {
                FileCommand::List { reply, .. } => {
                    lists += 1;
                    let entries = files
                        .iter()
                        .map(|path| FileEntry {
                            name: (*path).to_owned(),
                            name_lossy: false,
                            kind: FileKind::File,
                            size: Some(120),
                            modified_ms: None,
                        })
                        .collect();
                    let _ = reply.send(Ok(FileList {
                        path: String::new(),
                        entries,
                        truncated: false,
                    }));
                }
                FileCommand::Search { params, reply } => {
                    let q = params.query.to_lowercase();
                    searches.push(params.query);
                    let matches = files
                        .iter()
                        .filter(|path| path.to_lowercase().contains(&q))
                        .map(|path| FileMatch {
                            path: (*path).to_owned(),
                            path_lossy: false,
                            kind: FileKind::File,
                        })
                        .collect();
                    let _ = reply.send(Ok(FileSearch {
                        matches,
                        truncated: false,
                    }));
                }
            }
        }
    }
    (lists, searches)
}

fn rig(cx: &mut TestAppContext) -> (Rig, &mut VisualTestContext) {
    setup(cx);
    let (updates, rx) = unbounded_channel();
    let (handle, script) = ServiceHandle::scripted();
    let (shell, cx) = cx.add_window_view(|window, cx| {
        let store = cx.new(|cx| ServiceStore::following(rx, cx));
        Shell::with_store(
            store,
            Some(handle),
            None,
            UnavailableTeams.teams(),
            Box::new(UnavailableMarketplace),
            window,
            cx,
        )
    });
    updates
        .send(StoreUpdate::Connection(ConnectionState::Connected {
            server: "massorca".into(),
            version: "0.1.0".into(),
        }))
        .expect("store listens");
    updates
        .send(StoreUpdate::AgentKindsResync(vec![
            agent_kind("claude", "Claude Code", PackageState::Enabled),
            agent_kind("codex", "Codex", PackageState::Enabled),
        ]))
        .expect("store listens");
    updates
        .send(StoreUpdate::FilesOffered(true))
        .expect("store listens");
    updates
        .send(StoreUpdate::FileSearchOffered(true))
        .expect("store listens");
    let mut s_active = agent("s-active", "w1", 2_000);
    s_active.run = RunType::Chat;
    s_active.title = Some("Active session".to_owned());
    let mut s_past = agent("s-past", "w1", 1_000);
    s_past.title = Some("Auth rollout".to_owned());
    updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p1", "alpha")],
            workspaces: vec![workspace("w1", "p1", "main", 1)],
        })
        .expect("store listens");
    updates
        .send(StoreUpdate::AgentsResync(vec![s_active, s_past]))
        .expect("store listens");
    cx.run_until_parked();
    (
        Rig {
            shell,
            _updates: updates,
            script,
        },
        cx,
    )
}

#[gpui::test]
fn start_page_composer_at_menu_lists_agents_files_and_sessions_and_inserts_chips(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    rig.shell.update(cx, |shell, _| {
        shell.model.open_workspace("w1");
    });
    draw(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.start_composer("w1", cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    cx.simulate_input("check @");
    cx.run_until_parked();

    let (lists, _) = drain_file_commands(&mut rig.script, &["Cargo.toml"]);
    assert!(lists >= 1);
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("composer-mention-menu").is_some());
    assert!(
        cx.debug_bounds("composer-mention-empty").is_none(),
        "populated mention menu must not show empty state"
    );
    assert!(
        cx.debug_bounds("composer-mention-agent-icon-0").is_some(),
        "agent row in mention menu renders its agent icon"
    );

    // Pick first suggestion (Claude Code agent) with Enter -> inserts visual MentionChip.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    // Type `@car` to search files via file.search and insert a File chip.
    cx.simulate_input("@car");
    cx.run_until_parked();
    let (_, searches) = drain_file_commands(&mut rig.script, &["Cargo.toml"]);
    assert!(searches.iter().any(|q| q == "car"), "{searches:?}");
    cx.run_until_parked();
    draw(cx);

    let row = cx
        .debug_bounds("composer-mention-row-0")
        .expect("file suggestion row")
        .center();
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        let composer = shell.start_composer("w1", cx);
        let c = composer.read(cx);
        let chips = c.mention_chips();
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0].kind, MentionKind::Agent);
        assert_eq!(chips[0].agent, Some(UiAgentKind::Claude));
        assert_eq!(chips[0].key, "claude");
        assert_eq!(chips[1].kind, MentionKind::File);
        assert_eq!(chips[1].key, "Cargo.toml");
        assert_eq!(c.composed_draft(cx), "check @agent:claude @file:Cargo.toml");
    });
    assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
    assert!(cx.debug_bounds("composer-inline-mention-2").is_some());
}

#[gpui::test]
fn session_composer_at_menu_excludes_current_session_and_inserts_session_chip(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    rig.shell.update(cx, |shell, cx| {
        shell.open_session("s-active", cx);
    });
    draw(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.session_composer("s-active", cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    cx.simulate_input("continue from @rollout");
    cx.run_until_parked();
    let (_, searches) = drain_file_commands(&mut rig.script, &[]);
    assert!(searches.iter().any(|q| q == "rollout"), "{searches:?}");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("composer-mention-menu").is_some());
    assert!(cx.debug_bounds("composer-mention-empty").is_none());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        let composer = shell.session_composer("s-active", cx);
        let c = composer.read(cx);
        let chips = c.mention_chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].kind, MentionKind::Session);
        assert_eq!(chips[0].key, "s-past");
        assert_eq!(c.composed_draft(cx), "continue from @session:s-past");
    });
    assert!(cx.debug_bounds("composer-inline-mention-1").is_some());
}
