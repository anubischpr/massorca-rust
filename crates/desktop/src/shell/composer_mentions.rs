//! `@` mention and `/` slash command suggestions for the session and start-page composers (AG-37):
//! suggests agents, workspace files (via `file.list` / `file.search` and git status), sessions,
//! and `/massorca:*` workspace commands, updating the composer's suggestion menu without blocking typing.

use std::collections::BTreeSet;

use gpui::{Context, Entity, EntityId};
use massorca_protocol::methods::agents::{AgentKind, AgentSession};
use massorca_protocol::methods::files::{FileKind, FileListParams, FileSearchParams};
use massorca_protocol::methods::git::status::GitStatus;
use massorca_ui::components::composer::{Composer, MentionItem, MentionKind};

use super::Shell;
use super::rail::agent_kind;
use crate::model::agent_sessions::agent_of_kind;
use crate::model::home_start::home_choice;
use crate::model::start_page::first_workspace_of;
use crate::model::workspace_flow::ProjectChoice;

const MAX_AGENT_MENTIONS: usize = 4;
const MAX_FILE_MENTIONS: usize = 6;
const MAX_SESSION_MENTIONS: usize = 4;
/// File search waits this long after the last keystroke so rapid typing cancels intermediate RPCs.
const MENTION_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

struct WorkspaceSlashCommand {
    id: &'static str,
    command: &'static str,
    description: &'static str,
    keywords: &'static [&'static str],
}

const WORKSPACE_SLASH_COMMANDS: &[WorkspaceSlashCommand] = &[
    WorkspaceSlashCommand {
        id: "massorca:swarm",
        command: "/massorca:swarm",
        description: "Promote this session to Swarm Coordinator with persistent board, multi-lab workers, and verifier",
        keywords: &[
            "swarm",
            "massorca",
            "coordinator",
            "parallel",
            "workers",
            "verifier",
        ],
    },
    WorkspaceSlashCommand {
        id: "massorca:teamwork",
        command: "/massorca:teamwork",
        description: "Launch a multi-milestone autonomous Teamwork campaign with Sentinel scoping, Decision Gates, and independent verification",
        keywords: &[
            "teamwork",
            "massorca",
            "milestone",
            "autonomous",
            "sentinel",
            "orchestrator",
            "gates",
            "scoping",
        ],
    },
    WorkspaceSlashCommand {
        id: "massorca:boost",
        command: "/massorca:boost",
        description: "Deep coding with iterative challenger rounds, or read-only RCA when requested",
        keywords: &[
            "boost",
            "massorca",
            "deep",
            "challenger",
            "debug",
            "rca",
            "refactor",
            "research",
        ],
    },
    WorkspaceSlashCommand {
        id: "massorca:plan",
        command: "/massorca:plan",
        description: "Strictly read-only discovery, clarifying questions, structured plan, and approval gate",
        keywords: &[
            "plan",
            "massorca",
            "readonly",
            "questions",
            "checklist",
            "design",
        ],
    },
    WorkspaceSlashCommand {
        id: "massorca:grill-me",
        command: "/massorca:grill-me",
        description: "Strictly read-only design interview: walk every branch, one question per turn with a recommendation",
        keywords: &[
            "grill",
            "grill-me",
            "massorca",
            "design",
            "interview",
            "questions",
            "spec",
            "architecture",
            "readonly",
        ],
    },
];

/// Whether a file search started for `asked` is still the newest open query id.
pub(super) fn is_latest(asked: u64, latest: u64) -> bool {
    asked == latest
}

/// Which composer asked for `@` mention suggestions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ComposerMentionTarget {
    Workspace(String),
    Session(String),
    HomeStart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MentionFileTarget {
    Workspace(String),
    Project {
        id: String,
        prefixes: Vec<String>,
        fallback_workspace: Option<String>,
    },
}

impl MentionFileTarget {
    fn workspace_id(&self) -> Option<&str> {
        match self {
            Self::Workspace(ws) => Some(ws.as_str()),
            Self::Project { .. } => None,
        }
    }

    /// Normalizes path separators (`\` -> `/`), strips leading `./`, and for project-root mentions
    /// strips a leading `<project-name>/` or `<project-folder>/` prefix (including a bare trailing
    /// slash like `@perulaunch/` so it lists the project root).
    fn normalize_file_needle(&self, needle: &str) -> String {
        let mut normalized = needle.replace('\\', "/");
        while let Some(rest) = normalized.strip_prefix("./") {
            normalized = rest.to_owned();
        }
        if let Self::Project { prefixes, .. } = self {
            for prefix in prefixes {
                if let Some(rest) = normalized
                    .strip_prefix(prefix.as_str())
                    .and_then(|s| s.strip_prefix('/'))
                {
                    let mut trimmed = rest;
                    while let Some(next) = trimmed.strip_prefix("./") {
                        trimmed = next;
                    }
                    return trimmed.to_owned();
                }
            }
        }
        normalized
    }
}

struct MentionFetchContext {
    entity_id: EntityId,
    seq: u64,
    query_id: u64,
    file_target: MentionFileTarget,
    exclude_session: Option<String>,
    query: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MentionFileEntry {
    path: String,
    is_dir: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScopedKind {
    All,
    Agent,
    File,
    Folder,
    Session,
}

fn parse_query_scope(query: &str) -> (ScopedKind, String) {
    let trimmed = query.trim();
    let lower = trimmed.to_lowercase();
    if let Some(rest) = lower.strip_prefix("agent:") {
        (ScopedKind::Agent, rest.trim().to_owned())
    } else if let Some(rest) = lower.strip_prefix("file:") {
        (ScopedKind::File, rest.trim().to_owned())
    } else if let Some(rest) = lower.strip_prefix("folder:") {
        (ScopedKind::Folder, rest.trim().to_owned())
    } else if let Some(rest) = lower.strip_prefix("session:") {
        (ScopedKind::Session, rest.trim().to_owned())
    } else {
        (ScopedKind::All, lower)
    }
}

impl Shell {
    /// Updates `@` mention suggestions on `composer` for `query` (`None` closes and cancels pending file fetches).
    pub(super) fn handle_composer_mention_query(
        &mut self,
        target: &ComposerMentionTarget,
        composer: Entity<Composer>,
        query: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let entity_id = composer.entity_id();
        let Some(query) = query else {
            self.mention_requests.remove(&entity_id);
            composer.update(cx, |composer, cx| {
                composer.set_mention_loading(false, cx);
                composer.set_mention_suggestions(Vec::new(), cx);
            });
            return;
        };

        self.mention_seq = self.mention_seq.wrapping_add(1);
        let seq = self.mention_seq;
        self.mention_requests
            .insert(entity_id, (seq, query.clone()));

        if let Some(cmd_query) = query.strip_prefix('/') {
            let items = build_slash_command_suggestions(cmd_query);
            composer.update(cx, |composer, cx| {
                composer.set_mention_loading(false, cx);
                composer.set_mention_suggestions(items, cx);
            });
            return;
        }

        let file_target = self.mention_file_target(target, cx);
        let exclude_session = match target {
            ComposerMentionTarget::Session(session_id) => Some(session_id.clone()),
            _ => None,
        };

        let (scope, raw_needle) = parse_query_scope(&query);
        let effective_needle = file_target.as_ref().map_or_else(
            || raw_needle.clone(),
            |t| t.normalize_file_needle(&raw_needle),
        );
        let (initial, fetch_kind) = {
            let state = self.store.read(cx).state();
            let git_status = file_target
                .as_ref()
                .and_then(MentionFileTarget::workspace_id)
                .and_then(|ws| state.git.get(ws))
                .and_then(|git| git.status.as_ref())
                .and_then(|res| res.as_ref().ok());
            let items = build_mention_suggestions(
                &state.agent_kinds,
                &state.agents,
                git_status,
                &[],
                exclude_session.as_deref(),
                &query,
            );
            let wants_files = matches!(
                scope,
                ScopedKind::All | ScopedKind::File | ScopedKind::Folder
            );
            let fetch = if wants_files
                && self.service.is_some()
                && state.connection.is_connected()
                && file_target.is_some()
            {
                if effective_needle.is_empty() && state.files_offered {
                    Some(FileFetch::List)
                } else if !effective_needle.is_empty() && state.file_search_offered {
                    Some(FileFetch::Search(effective_needle))
                } else {
                    None
                }
            } else {
                None
            };
            (items, fetch)
        };

        composer.update(cx, |composer, cx| {
            composer.set_mention_suggestions(initial, cx);
            composer.set_mention_loading(fetch_kind.is_some(), cx);
        });

        let (Some(service), Some(file_target), Some(fetch)) =
            (self.service.clone(), file_target, fetch_kind)
        else {
            return;
        };

        let asked = composer.read(cx).mention_query_id();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            if matches!(fetch, FileFetch::Search(_)) {
                cx.background_executor().timer(MENTION_DEBOUNCE).await;
                let still_current = composer.read_with(cx, |composer, _| {
                    composer.mention_menu_open() && is_latest(asked, composer.mention_query_id())
                });
                if !still_current {
                    return;
                }
            }
            let (workspace, project, fallback_workspace) = match &file_target {
                MentionFileTarget::Workspace(ws) => (ws.clone(), None, None),
                MentionFileTarget::Project {
                    id,
                    fallback_workspace,
                    ..
                } => (String::new(), Some(id.clone()), fallback_workspace.clone()),
            };
            let entries: Vec<MentionFileEntry> = match fetch {
                FileFetch::List => match service
                    .file_list(FileListParams {
                        workspace,
                        project,
                        path: None,
                        limit: Some(12),
                    })
                    .await
                {
                    Ok(list) => list
                        .entries
                        .into_iter()
                        .map(|entry| MentionFileEntry {
                            path: entry.name,
                            is_dir: entry.kind == FileKind::Dir,
                        })
                        .collect(),
                    Err(refusal)
                        if refusal.code()
                            == Some(massorca_protocol::codes::REQUEST_INVALID_PARAMS)
                            && fallback_workspace.is_some() =>
                    {
                        service
                            .file_list(FileListParams {
                                workspace: fallback_workspace.unwrap_or_default(),
                                project: None,
                                path: None,
                                limit: Some(12),
                            })
                            .await
                            .map(|list| {
                                list.entries
                                    .into_iter()
                                    .map(|entry| MentionFileEntry {
                                        path: entry.name,
                                        is_dir: entry.kind == FileKind::Dir,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    }
                    Err(_) => Vec::new(),
                },
                FileFetch::Search(q) => match service
                    .file_search(FileSearchParams {
                        workspace,
                        project,
                        query: q.clone(),
                        limit: Some(12),
                    })
                    .await
                {
                    Ok(found) => found
                        .matches
                        .into_iter()
                        .map(|m| MentionFileEntry {
                            path: m.path,
                            is_dir: m.kind == FileKind::Dir,
                        })
                        .collect(),
                    Err(refusal)
                        if refusal.code()
                            == Some(massorca_protocol::codes::REQUEST_INVALID_PARAMS)
                            && fallback_workspace.is_some() =>
                    {
                        service
                            .file_search(FileSearchParams {
                                workspace: fallback_workspace.unwrap_or_default(),
                                project: None,
                                query: q,
                                limit: Some(12),
                            })
                            .await
                            .map(|found| {
                                found
                                    .matches
                                    .into_iter()
                                    .map(|m| MentionFileEntry {
                                        path: m.path,
                                        is_dir: m.kind == FileKind::Dir,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    }
                    Err(_) => Vec::new(),
                },
            };
            let fetch_ctx = MentionFetchContext {
                entity_id,
                seq,
                query_id: asked,
                file_target,
                exclude_session,
                query,
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.finish_composer_mention_files(&fetch_ctx, &entries, composer, cx);
            });
        })
        .detach();
    }

    fn finish_composer_mention_files(
        &mut self,
        ctx: &MentionFetchContext,
        service_files: &[MentionFileEntry],
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        if self.mention_requests.get(&ctx.entity_id) != Some(&(ctx.seq, ctx.query.clone())) {
            return;
        }
        {
            let current = composer.read(cx);
            if !current.mention_menu_open() || !is_latest(ctx.query_id, current.mention_query_id())
            {
                return;
            }
        }
        let items = {
            let state = self.store.read(cx).state();
            let git_status = ctx
                .file_target
                .workspace_id()
                .and_then(|ws| state.git.get(ws))
                .and_then(|git| git.status.as_ref())
                .and_then(|res| res.as_ref().ok());
            let effective_query = match parse_query_scope(&ctx.query) {
                (ScopedKind::File, needle) => {
                    format!("file:{}", ctx.file_target.normalize_file_needle(&needle))
                }
                (ScopedKind::Folder, needle) => {
                    format!("folder:{}", ctx.file_target.normalize_file_needle(&needle))
                }
                (ScopedKind::All, needle) => ctx.file_target.normalize_file_needle(&needle),
                _ => ctx.query.clone(),
            };
            let (file_origin, folder_origin) = match ctx.file_target {
                MentionFileTarget::Workspace(_) => ("Workspace file", "Workspace folder"),
                MentionFileTarget::Project { .. } => ("Project file", "Project folder"),
            };
            build_mention_suggestions_with_origin(
                &state.agent_kinds,
                &state.agents,
                git_status,
                service_files,
                file_origin,
                folder_origin,
                ctx.exclude_session.as_deref(),
                &effective_query,
            )
        };
        composer.update(cx, |composer, cx| {
            composer.set_mention_loading(false, cx);
            composer.set_mention_suggestions(items, cx);
        });
    }

    fn mention_file_target(
        &self,
        target: &ComposerMentionTarget,
        cx: &gpui::App,
    ) -> Option<MentionFileTarget> {
        let state = self.store.read(cx).state();
        match target {
            ComposerMentionTarget::Workspace(ws) => Some(MentionFileTarget::Workspace(ws.clone())),
            ComposerMentionTarget::Session(session_id) => state
                .agents
                .iter()
                .find(|session| session.id == *session_id)
                .map(|session| MentionFileTarget::Workspace(session.workspace_id.clone())),
            ComposerMentionTarget::HomeStart => {
                match home_choice(&state.projects, self.home_project.as_ref()) {
                    Some(ProjectChoice::Project(project_id)) => {
                        let mut prefixes = Vec::new();
                        if let Some(project) = state
                            .projects
                            .iter()
                            .find(|project| project.id == project_id)
                        {
                            let name = project.name.trim().to_lowercase();
                            if !name.is_empty() {
                                prefixes.push(name);
                            }
                            let trimmed_path = project.path.trim_end_matches(['/', '\\']);
                            if let Some(folder) = trimmed_path
                                .rsplit(['/', '\\'])
                                .next()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_lowercase)
                                && !prefixes.contains(&folder)
                            {
                                prefixes.push(folder);
                            }
                        }
                        let fallback_workspace = first_workspace_of(state, &project_id);
                        Some(MentionFileTarget::Project {
                            id: project_id,
                            prefixes,
                            fallback_workspace,
                        })
                    }
                    _ => None,
                }
            }
        }
    }
}

enum FileFetch {
    List,
    Search(String),
}

/// Builds `/` workspace command suggestions (`/massorca:swarm`, `/massorca:boost`, `/massorca:plan`, `/massorca:grill-me`)
/// filtered by `query` (the text typed after `/`).
pub(super) fn build_slash_command_suggestions(query: &str) -> Vec<MentionItem> {
    let needle = query.trim().to_ascii_lowercase();
    WORKSPACE_SLASH_COMMANDS
        .iter()
        .filter(|spec| {
            needle.is_empty()
                || spec.command.contains(&needle)
                || spec.id.contains(&needle)
                || spec.description.to_ascii_lowercase().contains(&needle)
                || spec.keywords.iter().any(|kw| kw.contains(&needle))
        })
        .map(|spec| {
            MentionItem::new(spec.id, MentionKind::Command, spec.command, spec.command)
                .detail(spec.description)
        })
        .collect()
}

/// Builds typed `@` mention suggestions across agents, workspace/project files & folders, and past/active sessions.
fn build_mention_suggestions(
    kinds: &[AgentKind],
    sessions: &[AgentSession],
    git_status: Option<&GitStatus>,
    service_files: &[MentionFileEntry],
    exclude_session: Option<&str>,
    query: &str,
) -> Vec<MentionItem> {
    build_mention_suggestions_with_origin(
        kinds,
        sessions,
        git_status,
        service_files,
        "Workspace file",
        "Workspace folder",
        exclude_session,
        query,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "keeps pure mention suggestion builder decoupled from Shell state"
)]
fn build_mention_suggestions_with_origin(
    kinds: &[AgentKind],
    sessions: &[AgentSession],
    git_status: Option<&GitStatus>,
    service_files: &[MentionFileEntry],
    file_origin: &'static str,
    folder_origin: &'static str,
    exclude_session: Option<&str>,
    query: &str,
) -> Vec<MentionItem> {
    let (scope, needle) = parse_query_scope(query);
    let mut items = Vec::new();

    if matches!(scope, ScopedKind::All | ScopedKind::Agent) {
        for kind in kinds
            .iter()
            .filter(|kind| {
                needle.is_empty()
                    || kind.id.to_lowercase().contains(&needle)
                    || kind.name.to_lowercase().contains(&needle)
            })
            .take(MAX_AGENT_MENTIONS)
        {
            let status = if kind.installed {
                "Ready"
            } else {
                "Not installed"
            };
            items.push(
                MentionItem::new(
                    kind.id.clone(),
                    MentionKind::Agent,
                    kind.name.clone(),
                    format!("@agent:{}", kind.id),
                )
                .agent(Some(agent_kind(agent_of_kind(&kind.id))))
                .detail(format!("{} · {status}", kind.id)),
            );
        }
    }

    if matches!(
        scope,
        ScopedKind::All | ScopedKind::File | ScopedKind::Folder
    ) {
        let mut seen_files = BTreeSet::new();
        let mut file_candidates: Vec<(&str, &'static str, bool)> = Vec::new();
        for entry in service_files {
            if seen_files.insert(entry.path.as_str()) {
                let origin = if entry.is_dir {
                    folder_origin
                } else {
                    file_origin
                };
                file_candidates.push((entry.path.as_str(), origin, entry.is_dir));
            }
        }
        if let Some(status) = git_status {
            for entry in &status.entries {
                if seen_files.insert(entry.path.as_str()) {
                    let is_dir = entry.path.ends_with('/');
                    let origin = if is_dir {
                        folder_origin
                    } else {
                        "Changed file"
                    };
                    file_candidates.push((entry.path.as_str(), origin, is_dir));
                }
            }
        }
        for (path, origin, is_dir) in file_candidates
            .into_iter()
            .filter(|(_, _, is_dir)| scope != ScopedKind::Folder || *is_dir)
            .filter(|(path, _, _)| needle.is_empty() || path.to_lowercase().contains(&needle))
            .take(MAX_FILE_MENTIONS)
        {
            let (kind, insert) = if is_dir {
                (MentionKind::Folder, format!("@folder:{path}"))
            } else {
                (MentionKind::File, format!("@file:{path}"))
            };
            items.push(
                MentionItem::new(path.to_owned(), kind, path.to_owned(), insert).detail(origin),
            );
        }
    }

    if matches!(scope, ScopedKind::All | ScopedKind::Session) {
        let mut session_list: Vec<&AgentSession> = sessions
            .iter()
            .filter(|session| {
                !session.archived
                    && !session.unlisted
                    && exclude_session.is_none_or(|excluded| session.id != excluded)
            })
            .collect();
        session_list.sort_by(|a, b| {
            let a_ms = a.activity.as_ref().map_or(a.created_at_ms, |act| act.at_ms);
            let b_ms = b.activity.as_ref().map_or(b.created_at_ms, |act| act.at_ms);
            b_ms.cmp(&a_ms).then_with(|| a.id.cmp(&b.id))
        });
        for session in session_list
            .into_iter()
            .filter(|session| {
                if needle.is_empty() {
                    return true;
                }
                let title = session.title.as_deref().unwrap_or_default().to_lowercase();
                title.contains(&needle)
                    || session.id.to_lowercase().contains(&needle)
                    || session.kind.to_lowercase().contains(&needle)
            })
            .take(MAX_SESSION_MENTIONS)
        {
            let label = session
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(&session.id);
            let kind_label = kinds
                .iter()
                .find(|kind| kind.id == session.kind)
                .map_or(session.kind.as_str(), |kind| kind.name.as_str());
            items.push(
                MentionItem::new(
                    session.id.clone(),
                    MentionKind::Session,
                    label.to_owned(),
                    format!("@session:{}", session.id),
                )
                .detail(format!("{kind_label} · {}", session.workspace_id)),
            );
        }
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::fixtures::{agent, agent_kind as fixture_agent_kind};
    use massorca_protocol::methods::agents::PackageState;

    #[test]
    fn builds_typed_suggestions_for_agents_files_and_sessions_and_filters_by_query() {
        let kinds = vec![
            fixture_agent_kind("claude", "Claude Code", PackageState::Enabled),
            fixture_agent_kind("codex", "Codex", PackageState::Enabled),
        ];
        let mut s1 = agent("s-auth", "w1", 5_000);
        s1.title = Some("Fix auth login".to_owned());
        let mut s2 = agent("s-current", "w1", 9_000);
        s2.title = Some("Current session".to_owned());
        let mut archived = agent("s-arch", "w1", 8_000);
        archived.archived = true;
        archived.title = Some("Old auth".to_owned());

        let files = vec![
            MentionFileEntry {
                path: "src/auth.rs".to_owned(),
                is_dir: false,
            },
            MentionFileEntry {
                path: "docs/identia".to_owned(),
                is_dir: true,
            },
            MentionFileEntry {
                path: "README.md".to_owned(),
                is_dir: false,
            },
        ];
        let all = build_mention_suggestions(
            &kinds,
            &[s1.clone(), s2.clone(), archived.clone()],
            None,
            &files,
            Some("s-current"),
            "",
        );
        assert!(all.iter().any(|item| {
            item.kind == MentionKind::Agent
                && item.id == "claude"
                && item.agent == Some(massorca_ui::components::agent_icon::AgentKind::Claude)
        }));
        assert!(
            all.iter()
                .any(|item| item.kind == MentionKind::File && item.id == "src/auth.rs")
        );
        assert!(all.iter().any(|item| {
            item.kind == MentionKind::Folder
                && item.id == "docs/identia"
                && item.insert == "@folder:docs/identia"
                && item.detail.as_deref() == Some("Workspace folder")
        }));
        assert!(
            all.iter()
                .any(|item| item.kind == MentionKind::Session && item.id == "s-auth")
        );
        assert!(!all.iter().any(|item| item.id == "s-current"));
        assert!(!all.iter().any(|item| item.id == "s-arch"));

        // Unlisted sessions (side questions, swarm and teamwork workers) are never offered.
        let mut hidden = agent("s-hidden", "w1", 9_500);
        hidden.unlisted = true;
        hidden.title = Some("Side question".to_owned());
        let with_hidden =
            build_mention_suggestions(&kinds, &[s1.clone(), hidden], None, &files, None, "");
        assert!(with_hidden.iter().any(|item| item.id == "s-auth"));
        assert!(!with_hidden.iter().any(|item| item.id == "s-hidden"));

        let filtered = build_mention_suggestions(
            &kinds,
            &[s1.clone(), s2.clone(), archived.clone()],
            None,
            &files,
            Some("s-current"),
            "auth",
        );
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].kind, MentionKind::File);
        assert_eq!(filtered[1].kind, MentionKind::Session);

        let scoped_file = build_mention_suggestions(
            &kinds,
            &[s1.clone(), s2.clone(), archived.clone()],
            None,
            &files,
            Some("s-current"),
            "file:auth",
        );
        assert_eq!(scoped_file.len(), 1);
        assert_eq!(scoped_file[0].kind, MentionKind::File);
        assert_eq!(scoped_file[0].id, "src/auth.rs");

        let scoped_folder = build_mention_suggestions(
            &kinds,
            &[s1, s2, archived],
            None,
            &files,
            Some("s-current"),
            "folder:identia",
        );
        assert_eq!(scoped_folder.len(), 1);
        assert_eq!(scoped_folder[0].kind, MentionKind::Folder);
        assert_eq!(scoped_folder[0].id, "docs/identia");
        assert_eq!(scoped_folder[0].insert, "@folder:docs/identia");
    }

    #[test]
    fn builds_and_filters_workspace_slash_command_suggestions() {
        let all = build_slash_command_suggestions("");
        let labels: Vec<&str> = all.iter().map(|item| item.label.as_ref()).collect();
        assert_eq!(
            labels,
            vec![
                "/massorca:swarm",
                "/massorca:teamwork",
                "/massorca:boost",
                "/massorca:plan",
                "/massorca:grill-me",
            ]
        );
        for item in &all {
            assert_eq!(item.kind, MentionKind::Command);
            assert_eq!(item.insert, item.label);
            assert!(
                item.detail
                    .as_deref()
                    .is_some_and(|detail| !detail.trim().is_empty()),
                "each slash command must carry a clear description"
            );
        }

        let by_prefix = build_slash_command_suggestions("massorca:");
        assert_eq!(by_prefix.len(), 5);

        let swarm = build_slash_command_suggestions("sw");
        assert_eq!(swarm.len(), 1);
        assert_eq!(swarm[0].insert, "/massorca:swarm");

        let teamwork = build_slash_command_suggestions("team");
        assert_eq!(teamwork.len(), 1);
        assert_eq!(teamwork[0].insert, "/massorca:teamwork");

        let boost = build_slash_command_suggestions("massorca:bo");
        assert_eq!(boost.len(), 1);
        assert_eq!(boost[0].insert, "/massorca:boost");

        let plan = build_slash_command_suggestions("plan");
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].insert, "/massorca:plan");

        for keyword in ["grill", "grill-me", "massorca:gr", "interview", "spec"] {
            let matches = build_slash_command_suggestions(keyword);
            assert_eq!(matches.len(), 1, "expected unique match for `{keyword}`");
            assert_eq!(matches[0].id, "massorca:grill-me");
            assert_eq!(matches[0].kind, MentionKind::Command);
            assert_eq!(matches[0].label, "/massorca:grill-me");
            assert_eq!(matches[0].insert, "/massorca:grill-me");
        }

        let design = build_slash_command_suggestions("design");
        assert!(
            design
                .iter()
                .any(|item| item.insert == "/massorca:grill-me")
        );
        let questions = build_slash_command_suggestions("questions");
        assert!(
            questions
                .iter()
                .any(|item| item.insert == "/massorca:grill-me")
        );

        assert!(build_slash_command_suggestions("nonexistent").is_empty());
    }
}
