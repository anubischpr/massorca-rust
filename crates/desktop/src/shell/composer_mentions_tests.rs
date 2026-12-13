//! Integration tests for `@` mention menu & typed chips in Start Page and Session composers (AG-37).

use super::*;
use crate::model::marketplace::UnavailableMarketplace;
use crate::model::teams::UnavailableTeams;
use crate::service::fixtures::{agent, agent_kind, project, workspace};
use crate::service::{Command as BridgeCommand, ConnectionState, FileCommand, Script, StoreUpdate};
use crate::shell::composer_mentions::is_latest;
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
                FileCommand::Read { .. }
                | FileCommand::Write { .. }
                | FileCommand::Complete { .. } => {}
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

    // Type `@car` to search files via file.search (debounced 150ms) and insert a File chip.
    cx.simulate_input("@car");
    cx.run_until_parked();
    let (_, premature_searches) = drain_file_commands(&mut rig.script, &["Cargo.toml"]);
    assert!(
        premature_searches.is_empty(),
        "file.search must wait for the 150ms debounce: {premature_searches:?}"
    );
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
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
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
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

#[test]
fn search_is_current_only_while_its_query_id_is_the_newest() {
    assert!(is_latest(4, 4));
    assert!(!is_latest(4, 5));
}

#[gpui::test]
fn rapid_typing_debounces_file_search_and_preserves_highlighted_item(cx: &mut TestAppContext) {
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

    // Type `@` + `a` + `u` within 150ms: only the final query runs `file.search`.
    cx.simulate_input("@a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(60));
    cx.run_until_parked();
    cx.simulate_input("u");
    cx.run_until_parked();
    let (_, premature) = drain_file_commands(&mut rig.script, &["src/auth.rs"]);
    assert!(
        premature.is_empty(),
        "intermediate queries within 150ms must not call file.search: {premature:?}"
    );

    // Highlight the "Auth rollout" session row (`s-past`, below `Claude` and `s-active`) before
    // the async file search finishes.
    draw(cx);
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();

    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    let (_, searches) = drain_file_commands(&mut rig.script, &["src/auth.rs"]);
    assert_eq!(
        searches,
        vec!["au".to_owned()],
        "only the latest debounced query runs file.search"
    );
    cx.run_until_parked();
    draw(cx);

    // Pressing Enter picks the session row ("Auth rollout") that stayed highlighted even after
    // `src/auth.rs` was inserted above it in the replaced list.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, cx| {
        let composer = shell.start_composer("w1", cx);
        let c = composer.read(cx);
        let chips = c.mention_chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].kind, MentionKind::Session);
        assert_eq!(chips[0].key, "s-past");
    });
}

#[gpui::test]
fn closing_mention_menu_before_debounce_cancels_file_search(cx: &mut TestAppContext) {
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

    cx.simulate_input("@car");
    cx.run_until_parked();
    cx.simulate_input(" ");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();

    let (_, searches) = drain_file_commands(&mut rig.script, &["Cargo.toml"]);
    assert!(
        searches.is_empty(),
        "closing the menu before 150ms must cancel the pending file.search: {searches:?}"
    );
}

#[gpui::test]
fn home_start_composer_searches_project_root_even_without_workspaces_and_handles_project_prefix(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    // Replace store with a project that has NO workspaces so `first_workspace_of` would be None.
    rig._updates
        .send(StoreUpdate::Resync {
            projects: vec![project("p-peru", "perulaunch")],
            workspaces: Vec::new(),
        })
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, _| {
        shell.home_project = Some(crate::model::workspace_flow::ProjectChoice::Project(
            "p-peru".to_owned(),
        ));
    });
    draw(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    let pdf_path = "docs/Requisitos_conectividad_Validacion_Biometrica_261019_145524.pdf";
    cx.simulate_input("@perulaunch/docs/Requisitos");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    let mut project_searches = Vec::new();
    while let Some(cmd) = rig.script.next() {
        if let BridgeCommand::Files(FileCommand::Search { params, reply }) = cmd {
            assert!(
                params.workspace.is_empty(),
                "HomeStart must search the project root rather than a worktree"
            );
            assert_eq!(params.project.as_deref(), Some("p-peru"));
            project_searches.push(params.query.clone());
            let q = params.query.to_lowercase();
            let matches = [pdf_path]
                .into_iter()
                .filter(|path| path.to_lowercase().contains(&q))
                .map(|path| FileMatch {
                    path: path.to_owned(),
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
    assert_eq!(project_searches, vec!["docs/requisitos".to_owned()]);
    cx.run_until_parked();
    draw(cx);

    let row = cx
        .debug_bounds("composer-mention-row-0")
        .expect("project file suggestion row")
        .center();
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();

    rig.shell.update(cx, |shell, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        let c = composer.read(cx);
        let chips = c.mention_chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].kind, MentionKind::File);
        assert_eq!(chips[0].key, pdf_path);
        assert_eq!(c.composed_draft(cx), format!("@file:{pdf_path}"));
    });
}

#[gpui::test]
fn home_start_normalizes_windows_separators_folder_basename_trailing_slash_and_old_host_fallback(
    cx: &mut TestAppContext,
) {
    let (mut rig, cx) = rig(cx);
    // Display name differs from the folder basename (`D:\projects\perulaunch`).
    let mut peru = project("p-peru", "Peru Launch");
    peru.path = r"D:\projects\perulaunch".to_owned();
    rig._updates
        .send(StoreUpdate::Resync {
            projects: vec![peru],
            workspaces: vec![workspace("w-peru", "p-peru", "main", 100)],
        })
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, _| {
        shell.home_project = Some(crate::model::workspace_flow::ProjectChoice::Project(
            "p-peru".to_owned(),
        ));
    });
    draw(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    // 1. Bare trailing slash `@perulaunch/` strips to empty query and lists project root.
    cx.simulate_input("@perulaunch/");
    cx.run_until_parked();
    let mut saw_project_list = false;
    while let Some(cmd) = rig.script.next() {
        if let BridgeCommand::Files(FileCommand::List { params, reply }) = cmd {
            assert!(params.workspace.is_empty());
            assert_eq!(params.project.as_deref(), Some("p-peru"));
            saw_project_list = true;
            let _ = reply.send(Ok(FileList {
                path: String::new(),
                entries: vec![FileEntry {
                    name: "README.md".to_owned(),
                    name_lossy: false,
                    kind: FileKind::File,
                    size: Some(10),
                    modified_ms: None,
                }],
                truncated: false,
            }));
        }
    }
    assert!(
        saw_project_list,
        "`@perulaunch/` must trigger project-root file.list"
    );

    // 2. Windows backslash query `@perulaunch\docs\Requisitos` matches folder basename and
    // falls back to `w-peru` if an older host refuses project-scoped search with invalid_params.
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        composer.update(cx, |composer, cx| {
            composer.set_draft("", cx);
            composer.focus(window, cx);
        });
    });
    cx.run_until_parked();
    let pdf_path = "docs/Requisitos_conectividad_Validacion_Biometrica_261019_145524.pdf";
    cx.simulate_input(r"@perulaunch\docs\Requisitos");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    let mut refused_project_call = false;
    while let Some(cmd) = rig.script.next() {
        if let BridgeCommand::Files(FileCommand::Search { params, reply }) = cmd {
            assert!(params.workspace.is_empty());
            assert_eq!(params.project.as_deref(), Some("p-peru"));
            assert_eq!(params.query, "docs/requisitos");
            refused_project_call = true;
            let _ = reply.send(Err(crate::service::Refusal::Failed {
                code: massorca_protocol::codes::REQUEST_INVALID_PARAMS.to_owned(),
                message: "workspace is required".to_owned(),
            }));
        }
    }
    assert!(refused_project_call);
    cx.run_until_parked();

    let mut saw_workspace_fallback = false;
    while let Some(cmd) = rig.script.next() {
        if let BridgeCommand::Files(FileCommand::Search { params, reply }) = cmd {
            assert_eq!(params.workspace, "w-peru");
            assert_eq!(params.project, None);
            assert_eq!(params.query, "docs/requisitos");
            saw_workspace_fallback = true;
            let _ = reply.send(Ok(FileSearch {
                matches: vec![FileMatch {
                    path: pdf_path.to_owned(),
                    path_lossy: false,
                    kind: FileKind::File,
                }],
                truncated: false,
            }));
        }
    }
    assert!(
        saw_workspace_fallback,
        "older hosts rejecting project-root file.search must fall back to the first workspace"
    );
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("composer-mention-row-0").is_some(),
        "fallback match must appear in the mention menu"
    );
}

#[gpui::test]
fn folder_matches_from_file_search_render_folder_icon_and_folder_chip(cx: &mut TestAppContext) {
    let (mut rig, cx) = rig(cx);
    let mut peru = project("p-peru", "perulaunch");
    peru.path = r"D:\projects\perulaunch".to_owned();
    rig._updates
        .send(StoreUpdate::Resync {
            projects: vec![peru],
            workspaces: Vec::new(),
        })
        .expect("store listens");
    cx.run_until_parked();
    rig.shell.update(cx, |shell, _| {
        shell.home_project = Some(crate::model::workspace_flow::ProjectChoice::Project(
            "p-peru".to_owned(),
        ));
    });
    draw(cx);
    rig.shell.update_in(cx, |shell, window, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        composer.update(cx, |composer, cx| composer.focus(window, cx));
    });
    cx.run_until_parked();

    cx.simulate_input("@identia");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    let mut answered = false;
    while let Some(cmd) = rig.script.next() {
        if let BridgeCommand::Files(FileCommand::Search { params, reply }) = cmd {
            assert_eq!(params.project.as_deref(), Some("p-peru"));
            assert_eq!(params.query, "identia");
            answered = true;
            let _ = reply.send(Ok(FileSearch {
                matches: vec![FileMatch {
                    path: "docs/identia".to_owned(),
                    path_lossy: false,
                    kind: FileKind::Dir,
                }],
                truncated: false,
            }));
        }
    }
    assert!(answered, "file.search should run for @identia");
    cx.run_until_parked();
    draw(cx);

    assert!(cx.debug_bounds("composer-mention-folder-icon-0").is_some());
    assert!(cx.debug_bounds("composer-mention-file-icon-0").is_none());

    let row = cx
        .debug_bounds("composer-mention-row-0")
        .expect("folder suggestion row")
        .center();
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    draw(cx);

    assert!(
        cx.debug_bounds("composer-inline-mention-folder-icon-1")
            .is_some()
    );
    rig.shell.update(cx, |shell, cx| {
        let composer = shell.start_composer(crate::model::home_start::HOME_START, cx);
        let c = composer.read(cx);
        let chips = c.mention_chips();
        assert_eq!(chips.len(), 1);
        assert_eq!(chips[0].kind, MentionKind::Folder);
        assert_eq!(chips[0].detail.as_deref(), Some("Project folder"));
        assert_eq!(c.composed_draft(cx), "@folder:docs/identia");
    });
}
