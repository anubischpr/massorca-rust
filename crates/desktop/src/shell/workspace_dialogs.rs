//! The state and actions behind the add-project and remove-workspace dialogs, and the menus
//! that open them (decision 0028). The service answers move the flows; the store changes only
//! through the events those calls cause.

use super::path_field::PickKind;
use super::project_icon::read_icon_file;
use super::project_mark::project_mark;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::Shell;

use crate::model::project_add::{
    ADD_PROJECT_LABEL, AddProjectForm, AddProjectSource, NO_PROJECTS_LABEL, account_key,
};
use crate::model::regions::Region;
use crate::model::service_view::is_teams_folder;
use crate::model::session_delete::{SessionDeleteFlow, SessionDeleteStage};
use crate::model::session_menu::{
    SessionFacts, SessionMenuFacts, SessionMenuId, SessionMenuRow, session_menu,
};
use crate::model::status_items::{StatusItem, visibility_menu_items};
use crate::model::teams::{ProjectId, TeamId};
use crate::model::workspace_flow::{
    ProjectChoice, ProjectIcon, RemoveFlow, RemoveStage, WorkspaceMenuEntry, WorkspaceMenuId,
    chosen_workspace_item, project_menu_rows, workspace_menu,
};
use crate::service::Refusal;
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable, Pixels, Point,
    ScrollHandle, Subscription, Task, Window,
};
use massorca_protocol::methods::hosted_services::{GhAccount, GhReposParams};
use massorca_protocol::methods::projects::{
    Project, ProjectAddParams, ProjectKind, ProjectRemoveParams,
};
use massorca_protocol::methods::terminals::TerminalState;
use massorca_protocol::methods::workspaces::{WorkspaceCreateParams, WorkspaceKind};
use massorca_ui::IconName;
use massorca_ui::components::list_row::ListMove;
use massorca_ui::components::menu::{MenuChoice, MenuEntry, MenuEvent, MenuItem, MenuView};
use massorca_ui::components::picker::{
    PickerEvent, PickerItem, PickerState, PickerStatus, PickerView,
};
use massorca_ui::components::popover::OverlayLayer;
use massorca_ui::components::project_icon_popover::ProjectIconChoice;
use massorca_ui::components::text_field::{TextField, TextFieldEvent};

/// The "Add a project" dialog: its path field, the form the fields feed, and the GitHub source's
/// account picker and repository search (SW-10). The request generations and the debounce task
/// stay here, shell-side: the form keeps only the plain state the service answers move. Tokens
/// never reach this state; the accounts are names and hosts only.
pub(super) struct AddProjectDialog {
    pub form: AddProjectForm,
    pub path: Entity<TextField>,
    /// The GitHub account picker: signed-in `gh` accounts only.
    pub account: Entity<PickerView>,
    /// The repository search field of the chosen account.
    pub repo_search: Entity<TextField>,
    /// Scroll state of the repository list, so keyboard navigation keeps the active row in view.
    pub repo_scroll: ScrollHandle,
    /// Focus handle of the repository list container for keyboard navigation.
    pub repo_list_focus: FocusHandle,
    /// Which open of the dialog this is ([`next_dialog_instance`]): an answer to a request of a
    /// closed dialog never reaches a dialog opened after it, whatever its generations say.
    instance: u64,
    /// Which account request is current; an older answer is dropped.
    accounts_generation: u64,
    /// Which repository request is current; an older answer is dropped.
    repos_generation: u64,
    /// The repository search that waits out the debounce; closing the dialog cancels it.
    repo_debounce: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for AddProjectDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The debounce task is not `Debug`; nothing here needs more than the form.
        f.debug_struct("AddProjectDialog")
            .field("form", &self.form)
            .finish_non_exhaustive()
    }
}

/// The source of [`next_dialog_instance`].
static DIALOG_INSTANCE: AtomicU64 = AtomicU64::new(1);

/// A token no other dialog open has had: each open of a dialog whose requests can outlive it takes
/// one, and each request checks it on the way back, so a closed dialog's late answer is dropped
/// even by a dialog opened after it for the same thing.
pub(super) fn next_dialog_instance() -> u64 {
    DIALOG_INSTANCE.fetch_add(1, Ordering::Relaxed)
}

/// How long the repository search waits after the last keystroke (SW-10).
const REPO_SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// One signed-in account as a picker choice: its key, and "login (host)".
fn account_picker_item(account: &GhAccount) -> PickerItem {
    PickerItem::new(
        account_key(account),
        format!("{} ({})", account.login, account.host),
    )
}

/// The rows of a project menu: every project with `chosen` checked, a caption when there are no
/// projects, then a separator and "Add a project…" last (A38). Both start pages use it, so
/// their menus list the same rows.
pub(super) fn project_menu(
    projects: &[Project],
    chosen: Option<&ProjectChoice>,
) -> (Vec<MenuEntry>, Vec<Option<ProjectMenuChoice>>) {
    let mut entries: Vec<MenuEntry> = Vec::new();
    let mut choices: Vec<Option<ProjectMenuChoice>> = Vec::new();
    if !projects
        .iter()
        .any(|project| !is_teams_folder(&project.path))
    {
        entries.push(MenuEntry::Group(NO_PROJECTS_LABEL.into()));
        choices.push(None);
    }
    for row in project_menu_rows(projects) {
        let item = MenuItem::new(row.label.clone()).checked(chosen == Some(&row.choice));
        let item = match row.glyph {
            Some(glyph) => item.leading_element(move || project_mark(&glyph)),
            None => item.icon(icon_of(row.icon)),
        };
        entries.push(item.into());
        choices.push(Some(ProjectMenuChoice::Project(row.choice)));
    }
    entries.push(MenuEntry::Separator);
    choices.push(None);
    entries.push(
        MenuItem::new(ADD_PROJECT_LABEL)
            .icon(IconName::FolderPlus)
            .into(),
    );
    choices.push(Some(ProjectMenuChoice::AddProject));
    (entries, choices)
}

/// What a row of the project menu does when chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ProjectMenuChoice {
    Project(ProjectChoice),
    AddProject,
}

/// What an open menu's rows stand for.
#[derive(Debug)]
pub(super) enum MenuTarget {
    /// A workspace's menu: its rows, and the workspace they act on.
    Workspace {
        id: String,
        rows: Vec<WorkspaceMenuEntry>,
    },
    /// A session row's menu: the session it acts on (None while its workspace has none), the workspace whose
    /// folder it names, and its rows.
    Session {
        session: Option<String>,
        workspace: String,
        rows: Vec<SessionMenuRow>,
    },
    /// A session a paired host runs: the host it runs on, the session, its rows, and its folder on that host.
    RemoteSession {
        host: String,
        session: String,
        rows: Vec<SessionMenuRow>,
        path: Option<String>,
    },
    /// One entry per menu row, with `None` for the heading.
    StatusItems(Vec<Option<StatusItem>>),
    /// The start page's project menu: the rows of the project menu, chosen to open a start page.
    StartProject(Vec<Option<ProjectMenuChoice>>),
    /// The project menu of the start page with no workspace: chosen to create the workspace in.
    HomeProject(Vec<Option<ProjectMenuChoice>>),
    /// A Marketplace item card's More menu: the item and its rows.
    MarketplaceItem {
        item: crate::model::marketplace::MarketplaceItemId,
        rows: Vec<crate::model::marketplace::ItemMenuId>,
    },
    /// A Bot Teams project row's context menu in the Sidebar.
    TeamProject {
        team: TeamId,
        project: ProjectId,
        rows: Vec<Option<crate::shell::teams::ProjectMenuRow>>,
    },
    /// The "+" menu on the Work panel's tab strip.
    WorkAdd(Vec<massorca_ui::components::work_panel_tabs::WorkTabKind>),
    /// A project row's context menu in the Sidebar.
    ProjectContext {
        id: String,
        name: String,
        path: String,
        rows: Vec<Option<ProjectContextAction>>,
    },
}

/// Actions in a project row's right-click menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectContextAction {
    NewSession,
    CopyName,
    Edit,
    ShowInExplorer,
    Delete,
}

#[derive(Debug)]
pub(super) struct OpenMenu {
    pub menu: Entity<MenuView>,
    pub at: Point<Pixels>,
    pub target: MenuTarget,
    _subscription: Subscription,
}

/// Which workspace dialogs and menus are open: at most one add-project dialog and one remove
/// flow.
#[derive(Debug, Default)]
pub(super) struct WorkspaceDialogs {
    pub add_project: Option<AddProjectDialog>,
    pub remove: Option<RemoveFlow>,
    pub menu: Option<OpenMenu>,
    pub delete_session: Option<SessionDeleteFlow>,
}

pub(super) fn icon_of(icon: ProjectIcon) -> IconName {
    match icon {
        ProjectIcon::Folder => IconName::Folder,
        ProjectIcon::FolderStruck => IconName::FolderX,
    }
}

/// The rows as the ui menu draws them: an off row shows its reason, a submenu lists its items and
/// Delete is destructive (D-WS-02).
fn menu_entries(rows: &[WorkspaceMenuEntry]) -> Vec<MenuEntry> {
    rows.iter()
        .map(|row| match row {
            WorkspaceMenuEntry::Item { id, label, off } => item_entry(*id, label, *off),
            WorkspaceMenuEntry::Submenu { id, label, items } => MenuItem::new(*label)
                .icon(menu_icon(*id))
                .submenu(menu_entries(items))
                .into(),
            WorkspaceMenuEntry::Divider => MenuEntry::Separator,
        })
        .collect()
}

fn item_entry(id: WorkspaceMenuId, label: &'static str, off: Option<&'static str>) -> MenuEntry {
    let mut item = MenuItem::new(label).icon(menu_icon(id));
    if let Some(reason) = off {
        item = item.disabled(reason);
    }
    if id == WorkspaceMenuId::Delete {
        item = item.destructive();
    }
    item.into()
}

/// The session menu's rows as the ui menu draws them: each action with its icon and words, and the divider
/// before Delete session (A97).
fn session_menu_entries(rows: &[SessionMenuRow]) -> Vec<MenuEntry> {
    rows.iter()
        .map(|row| match row {
            SessionMenuRow::Item(id) => MenuEntry::from(session_item(*id)),
            SessionMenuRow::Divider => MenuEntry::Separator,
        })
        .collect()
}

fn session_item(id: SessionMenuId) -> MenuItem {
    let (label, icon) = match id {
        SessionMenuId::Stop => ("Stop", IconName::Square),
        SessionMenuId::CopyPath => ("Copy path", IconName::Copy),
        SessionMenuId::OpenFolder => ("Open folder", IconName::Folder),
        SessionMenuId::RevealInWorkPanel => ("Reveal in Work panel", IconName::PanelRight),
        SessionMenuId::Rename => ("Rename", IconName::Pencil),
        SessionMenuId::Archive => ("Archive session", IconName::EyeOff),
        SessionMenuId::Unarchive => ("Unarchive session", IconName::Eye),
        SessionMenuId::PinWorkspace => ("Pin workspace", IconName::Star),
        SessionMenuId::UnpinWorkspace => ("Unpin workspace", IconName::Star),
        SessionMenuId::ArchiveWorkspace => ("Archive workspace", IconName::EyeOff),
        SessionMenuId::UnarchiveWorkspace => ("Unarchive workspace", IconName::Eye),
        SessionMenuId::Delete => ("Delete session…", IconName::Trash2),
    };
    let item = MenuItem::new(label).icon(icon);
    if id == SessionMenuId::Delete {
        item.destructive()
    } else {
        item
    }
}

fn menu_icon(id: WorkspaceMenuId) -> IconName {
    match id {
        WorkspaceMenuId::NewSession => IconName::MessageSquare,
        WorkspaceMenuId::OpenIn => IconName::ExternalLink,
        WorkspaceMenuId::OpenFileManager => IconName::Folder,
        WorkspaceMenuId::OpenTerminal => IconName::SquareTerminal,
        WorkspaceMenuId::OpenEditor | WorkspaceMenuId::Developer => IconName::Code,
        WorkspaceMenuId::Rename | WorkspaceMenuId::EditWorkspace => IconName::Pencil,
        WorkspaceMenuId::SourceControl | WorkspaceMenuId::CopyBranch => IconName::GitBranch,
        WorkspaceMenuId::CopyPath => IconName::Copy,
        WorkspaceMenuId::RevealInWorkPanel => IconName::PanelRight,
        WorkspaceMenuId::Delete => IconName::Trash2,
    }
}

impl Shell {
    /// The context menu of a workspace (D-WS-02). No tree row opens it now (A97); the project row menu will.
    #[expect(
        dead_code,
        reason = "workspace menu waits for the project row menu (A97)"
    )]
    pub(super) fn open_workspace_menu(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.service.is_none() {
            return;
        }
        let Some(rows) = self
            .store
            .read(cx)
            .state()
            .workspace(&id)
            .map(workspace_menu)
        else {
            return;
        };
        self.open_menu(
            menu_entries(&rows),
            MenuTarget::Workspace { id, rows },
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// The context menu of a session row (A97), or of a workspace's row while it has no session.
    pub(super) fn open_session_menu(
        &mut self,
        session: Option<String>,
        workspace: String,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.service.is_none() {
            return;
        }
        let rows = {
            let state = self.store.read(cx).state();
            let Some(ws) = state.workspace(&workspace) else {
                return;
            };
            let facts = match session.as_deref() {
                Some(id) => {
                    let Some(agent) = state.agents.iter().find(|agent| agent.id == id) else {
                        return;
                    };
                    Some(SessionFacts {
                        running: agent.execution.state != TerminalState::Exited,
                        has_terminal: agent.terminal_id.is_some(),
                        archived: agent.archived,
                    })
                }
                None => None,
            };
            session_menu(SessionMenuFacts {
                session: facts,
                local,
                delete_offered: state.agent_archive,
                archive_offered: state.agent_archive,
                workspace_pin_offered: state.workspace_pin,
                workspace_archive_offered: state.workspace_archive,
                workspace_pinned: ws.pinned,
                workspace_archived: ws.archived,
            })
        };
        self.open_menu(
            session_menu_entries(&rows),
            MenuTarget::Session {
                session,
                workspace,
                rows,
            },
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// The context menu of a session row that a paired host runs (STAT-16). Its rows are decided from the host's own
    /// report: Stop is offered only while the host is reached and the run has not ended.
    pub(super) fn open_remote_session_menu(
        &mut self,
        host: String,
        session: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.service.is_none() {
            return;
        }
        let (rows, path) = {
            let state = self.store.read(cx).state();
            let Some(held) = state.host_sessions.get(&host) else {
                return;
            };
            let Some(agent) = held.sessions.iter().find(|agent| agent.id == session) else {
                return;
            };
            let facts = SessionFacts {
                running: held.reached && agent.execution.state != TerminalState::Exited,
                has_terminal: false,
                archived: false,
            };
            let path = held
                .workspaces
                .iter()
                .find(|workspace| workspace.id == agent.workspace_id)
                .map(|workspace| workspace.path.clone());
            let rows = session_menu(SessionMenuFacts {
                session: Some(facts),
                local: false,
                delete_offered: false,
                archive_offered: false,
                workspace_pin_offered: false,
                workspace_archive_offered: false,
                workspace_pinned: false,
                workspace_archived: false,
            });
            (rows, path)
        };
        self.open_menu(
            session_menu_entries(&rows),
            MenuTarget::RemoteSession {
                host,
                session,
                rows,
                path,
            },
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    /// Runs a chosen row of a session a paired host runs. Stop reaches that host's own connection, never This PC's
    /// service. The rows that act on This PC's folders or terminals are not offered for these sessions.
    pub(super) fn run_remote_session_action(
        &mut self,
        host: &str,
        session: &str,
        path: Option<&str>,
        action: SessionMenuId,
        cx: &mut Context<Self>,
    ) {
        match action {
            SessionMenuId::Stop => {
                let Some(service) = self.service.clone() else {
                    return;
                };
                let (host, session) = (host.to_owned(), session.to_owned());
                cx.spawn(async move |_, _| {
                    // The host's follower reports the change; a refusal leaves the session as it was.
                    let _ = service.host_agent_stop(&host, &session).await;
                })
                .detach();
            }
            SessionMenuId::CopyPath => {
                if let Some(path) = path {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.to_owned()));
                }
            }
            SessionMenuId::OpenFolder
            | SessionMenuId::RevealInWorkPanel
            | SessionMenuId::Rename
            | SessionMenuId::Archive
            | SessionMenuId::Unarchive
            | SessionMenuId::PinWorkspace
            | SessionMenuId::UnpinWorkspace
            | SessionMenuId::ArchiveWorkspace
            | SessionMenuId::UnarchiveWorkspace
            | SessionMenuId::Delete => {}
        }
    }

    /// Runs a chosen workspace row. Rows that are off never reach here.
    fn run_workspace_action(&mut self, id: &str, action: WorkspaceMenuId, cx: &mut Context<Self>) {
        match action {
            WorkspaceMenuId::Delete => self.open_remove(id, cx),
            WorkspaceMenuId::CopyPath | WorkspaceMenuId::CopyBranch => {
                let text = self
                    .store
                    .read(cx)
                    .state()
                    .workspace(id)
                    .and_then(|workspace| {
                        if action == WorkspaceMenuId::CopyBranch {
                            workspace.branch.clone()
                        } else {
                            Some(workspace.path.clone())
                        }
                    });
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            WorkspaceMenuId::NewSession => self.open_new_session(id, cx),
            WorkspaceMenuId::OpenIn
            | WorkspaceMenuId::OpenFileManager
            | WorkspaceMenuId::OpenTerminal
            | WorkspaceMenuId::OpenEditor
            | WorkspaceMenuId::Rename
            | WorkspaceMenuId::EditWorkspace
            | WorkspaceMenuId::SourceControl
            | WorkspaceMenuId::Developer
            | WorkspaceMenuId::RevealInWorkPanel => {}
        }
    }

    /// Runs a chosen session row. Stop reaches the service; the other rows act on this PC.
    pub(super) fn run_session_action(
        &mut self,
        session: Option<&str>,
        workspace: &str,
        action: SessionMenuId,
        cx: &mut Context<Self>,
    ) {
        match action {
            SessionMenuId::Stop => {
                let (Some(session), Some(service)) = (session, self.service.clone()) else {
                    return;
                };
                let session = session.to_owned();
                cx.spawn(async move |_, _| {
                    // The store follows the service's own event; a refusal leaves the session as it was.
                    let _ = service.agent_stop(&session).await;
                })
                .detach();
            }
            SessionMenuId::CopyPath => {
                if let Some(path) = self.workspace_path(workspace, cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(path));
                }
            }
            SessionMenuId::OpenFolder => {
                if let Some(path) = self.workspace_path(workspace, cx) {
                    cx.open_with_system(Path::new(&path));
                }
            }
            SessionMenuId::RevealInWorkPanel => {
                let terminal = session.and_then(|id| {
                    self.store
                        .read(cx)
                        .state()
                        .agents
                        .iter()
                        .find(|agent| agent.id == id)
                        .and_then(|agent| agent.terminal_id.clone())
                });
                if let Some(terminal) = terminal {
                    self.model.show_region(Region::WorkPanel);
                    self.reveal_terminal(workspace, &terminal, cx);
                }
            }
            SessionMenuId::Delete => {
                if let Some(session) = session {
                    self.open_delete_session(session, cx);
                }
            }
            SessionMenuId::Rename => {
                if let Some(session) = session {
                    self.start_session_rename(session, cx);
                }
            }
            SessionMenuId::Archive | SessionMenuId::Unarchive => {
                let (Some(session), Some(service)) = (session, self.service.clone()) else {
                    return;
                };
                let (session, archived) = (session.to_owned(), action == SessionMenuId::Archive);
                cx.spawn(async move |_, _| {
                    // The store follows the service's own answer; a refusal leaves the session as it was.
                    let _ = service.agent_archive(&session, archived).await;
                })
                .detach();
            }
            SessionMenuId::PinWorkspace | SessionMenuId::UnpinWorkspace => {
                let Some(service) = self.service.clone() else {
                    return;
                };
                let (workspace, pinned) =
                    (workspace.to_owned(), action == SessionMenuId::PinWorkspace);
                cx.spawn(async move |_, _| {
                    // The store follows the service's own answer; a refusal leaves the workspace as it was.
                    let _ = service.workspace_pin(&workspace, pinned).await;
                })
                .detach();
            }
            SessionMenuId::ArchiveWorkspace | SessionMenuId::UnarchiveWorkspace => {
                let Some(service) = self.service.clone() else {
                    return;
                };
                let (workspace, archived) = (
                    workspace.to_owned(),
                    action == SessionMenuId::ArchiveWorkspace,
                );
                cx.spawn(async move |_, _| {
                    // The store follows the service's own answer; a refusal leaves the workspace as it was.
                    let _ = service.workspace_archive(&workspace, archived).await;
                })
                .detach();
            }
        }
    }

    fn workspace_path(&self, workspace: &str, cx: &App) -> Option<String> {
        self.store
            .read(cx)
            .state()
            .workspace(workspace)
            .map(|workspace| workspace.path.clone())
    }

    /// "Add a project…": a dialog for the path of a folder or repository (A38), with a local and a
    /// GitHub source (SW-10). Needs a service. The GitHub accounts are not read until the person
    /// switches to that source.
    pub(super) fn open_add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.service.is_none() || self.dialogs.add_project.is_some() {
            return;
        }
        let path = cx.new(|cx| {
            TextField::new(cx)
                .label("Folder path")
                .placeholder("Path to a folder or Git repository")
        });
        let account = cx.new(|cx| {
            PickerView::new(
                "add-project-github-account",
                "GitHub account",
                "Choose a signed-in account",
                PickerState::new("accounts", Vec::new()),
                cx,
            )
            .layer(OverlayLayer::Dialog)
            .searchable(false)
            .trigger_selector("add-project-github-account")
        });
        let repo_search = cx.new(|cx| {
            TextField::new(cx)
                .label("Search repositories")
                .placeholder("Search repositories")
                .leading_icon(IconName::Search)
                .clearable()
                .search()
        });
        let focus = path.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let path_events = cx.subscribe_in(
            &path,
            window,
            |shell, _, event: &TextFieldEvent, _, cx| match event {
                TextFieldEvent::Changed => shell.read_add_project_path(cx),
                TextFieldEvent::Submitted => shell.submit_add_project(cx),
            },
        );
        let repo_events = cx.subscribe_in(
            &repo_search,
            window,
            |shell, _, event: &TextFieldEvent, _, cx| match event {
                TextFieldEvent::Changed => shell.read_add_project_repo_query(cx),
                TextFieldEvent::Submitted => shell.submit_add_project_repo_search(cx),
            },
        );
        let account_events = cx.subscribe_in(
            &account,
            window,
            |shell, _, event: &PickerEvent, _, cx| match event {
                PickerEvent::Chosen(key) => shell.choose_add_project_account(key.as_ref(), cx),
                PickerEvent::Retry => shell.retry_add_project_accounts(cx),
                _ => {}
            },
        );
        self.dialogs.add_project = Some(AddProjectDialog {
            form: AddProjectForm::default(),
            path,
            account,
            repo_search,
            repo_scroll: ScrollHandle::new(),
            repo_list_focus: cx.focus_handle(),
            instance: next_dialog_instance(),
            accounts_generation: 0,
            repos_generation: 0,
            repo_debounce: None,
            _subscriptions: vec![path_events, repo_events, account_events],
        });
        cx.notify();
    }

    /// Copies the typed path into the form, and clears its refusal once the path changes.
    fn read_add_project_path(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        dialog.form.path = dialog.path.read(cx).text().to_owned();
        if dialog.form.path_error.take().is_some() {
            dialog
                .path
                .update(cx, |field, cx| field.set_error(None, cx));
        }
        cx.notify();
    }

    /// The source switch of the add-project dialog (SW-10): a local folder, or a GitHub repository
    /// cloned with a signed-in account. The accounts are read on the first switch to GitHub, and a
    /// load or search that leaving GitHub abandoned is started again on the way back.
    pub(super) fn set_add_project_source(
        &mut self,
        source: AddProjectSource,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        // A running clone keeps its tab: its progress and any refusal belong to it.
        if dialog.form.source == source || dialog.form.busy {
            return;
        }
        if dialog.form.source == AddProjectSource::GitHub {
            // Leaving GitHub abandons its requests: a pending search is cancelled, and the answers
            // still out no longer match any request, so they cannot land after a return.
            if dialog.repo_debounce.take().is_some() {
                dialog.form.interrupt_repo_search();
            }
            dialog.accounts_generation += 1;
            dialog.repos_generation += 1;
        }
        dialog.form.set_source(source);
        // The form dropped the path refusal; the field drops the error it draws for it too.
        dialog
            .path
            .update(cx, |field, cx| field.set_error(None, cx));
        dialog.repo_debounce = None;
        let github = source == AddProjectSource::GitHub;
        let load_accounts = github && dialog.form.needs_accounts_load();
        let load_repos = github && dialog.form.needs_repos_load();
        cx.notify();
        if load_accounts {
            self.load_add_project_accounts(cx);
        }
        if load_repos {
            self.load_add_project_repos(cx);
        }
    }

    /// Reads the signed-in `gh` accounts for the GitHub source (SW-10). Tokens stay in the service;
    /// the answer holds names and hosts only.
    fn load_add_project_accounts(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(dialog)) =
            (self.service.clone(), self.dialogs.add_project.as_mut())
        else {
            return;
        };
        if dialog.form.source != AddProjectSource::GitHub {
            return;
        }
        dialog.accounts_generation += 1;
        let (instance, generation) = (dialog.instance, dialog.accounts_generation);
        dialog.form.begin_accounts();
        dialog.account.update(cx, |picker, cx| {
            picker.set_status(PickerStatus::Loading, cx)
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.gh_accounts(None, false).await;
            this.update(cx, |shell, cx| {
                // A closed or reopened dialog, another source, or a newer request: the answer is
                // not for this view.
                let Some(dialog) = shell.dialogs.add_project.as_mut() else {
                    return;
                };
                if dialog.instance != instance
                    || dialog.form.source != AddProjectSource::GitHub
                    || dialog.accounts_generation != generation
                {
                    return;
                }
                match result {
                    Ok(status) => {
                        dialog.form.apply_accounts(status);
                        let items: Vec<PickerItem> = dialog
                            .form
                            .accounts
                            .iter()
                            .map(account_picker_item)
                            .collect();
                        let selected = dialog
                            .form
                            .account
                            .as_ref()
                            .map(|account| format!("{}/{}", account.host, account.login));
                        dialog.account.update(cx, |picker, cx| {
                            picker.set_items(items, cx);
                            picker.set_status(PickerStatus::Ready, cx);
                            picker.set_selected(selected.as_deref(), cx);
                        });
                    }
                    Err(refusal) => {
                        let message = refusal.message();
                        dialog.form.refuse_accounts(message);
                        dialog
                            .account
                            .update(cx, |picker, cx| picker.set_status(PickerStatus::Error, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Retry in the account picker's error state: reads the accounts again (SW-10).
    fn retry_add_project_accounts(&mut self, cx: &mut Context<Self>) {
        if self
            .dialogs
            .add_project
            .as_ref()
            .is_some_and(|dialog| dialog.form.source == AddProjectSource::GitHub)
        {
            self.load_add_project_accounts(cx);
        }
    }

    /// A chosen account: the form keeps the account, and its repositories are read at once (SW-10).
    /// Choosing another account clears the repositories the previous one listed.
    fn choose_add_project_account(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        if dialog.form.source != AddProjectSource::GitHub || dialog.form.busy {
            return;
        }
        // The query belongs to the search, not one account. Keep it visible and use it for the
        // new account, but cancel the old account's pending debounce.
        dialog.repo_debounce = None;
        dialog.form.choose_account(key);
        if dialog.form.account.is_none() {
            return;
        }
        dialog
            .account
            .update(cx, |picker, cx| picker.set_selected(Some(key), cx));
        self.load_add_project_repos(cx);
    }

    /// The repository search's keystrokes: the form keeps the query, and a new request waits out
    /// the debounce, replacing the one before it (SW-10).
    fn read_add_project_repo_query(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        let query = dialog.repo_search.read(cx).text().to_owned();
        dialog.form.set_repo_query(query);
        let instance = dialog.instance;
        dialog.repo_debounce = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REPO_SEARCH_DEBOUNCE).await;
            this.update(cx, |shell, cx| {
                if let Some(dialog) = shell.dialogs.add_project.as_mut()
                    && dialog.instance == instance
                    && dialog.form.source == AddProjectSource::GitHub
                    && dialog.form.account.is_some()
                {
                    shell.load_add_project_repos(cx);
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// Enter in the repository search field: selects the keyboard-highlighted row when settled, or
    /// runs the search at once without waiting for the debounce.
    fn submit_add_project_repo_search(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        if dialog.form.busy {
            return;
        }
        if !dialog.form.repo_search_pending() && dialog.form.choose_active_repo() {
            cx.notify();
            return;
        }
        self.search_add_project_repos_now(cx);
    }

    /// The repository search's Enter: the request goes out at once, without waiting for the debounce.
    fn search_add_project_repos_now(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            if dialog.form.busy {
                return;
            }
            dialog.repo_debounce = None;
        }
        self.load_add_project_repos(cx);
    }

    /// Moves the keyboard highlight in the GitHub repository list and scrolls it into view.
    pub(super) fn move_add_project_repo_active(
        &mut self,
        movement: ListMove,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return false;
        };
        let Some(index) = dialog.form.move_repo_active(movement) else {
            return false;
        };
        dialog.repo_scroll.scroll_to_item(index);
        cx.notify();
        true
    }

    /// Selects the keyboard-highlighted GitHub repository row.
    pub(super) fn choose_active_add_project_repo(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return false;
        };
        if !dialog.form.choose_active_repo() {
            return false;
        }
        cx.notify();
        true
    }

    /// Retry in the repository list's error state: searches the chosen account again (SW-10).
    pub(super) fn retry_add_project_repos(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            if dialog.form.source != AddProjectSource::GitHub || dialog.form.busy {
                return;
            }
            dialog.repo_debounce = None;
        }
        self.load_add_project_repos(cx);
    }

    /// Reads the chosen account's repositories from `gh` (SW-10): every search asks for the first
    /// page of a hundred, with the query only when it is not empty. An answer that no longer
    /// matches the account or the query the person sees is dropped.
    fn load_add_project_repos(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.service.clone() else {
            // Without the service the search cannot run: say so rather than leave it searching for good.
            if let Some(dialog) = self.dialogs.add_project.as_mut()
                && dialog.form.source == AddProjectSource::GitHub
            {
                dialog
                    .form
                    .refuse_repos("The service is not connected.".to_owned());
                cx.notify();
            }
            return;
        };
        let Some(dialog) = self.dialogs.add_project.as_mut() else {
            return;
        };
        if dialog.form.source != AddProjectSource::GitHub || dialog.form.busy {
            return;
        }
        let Some(account) = dialog.form.account.clone() else {
            return;
        };
        let query = dialog.form.repo_query.trim().to_owned();
        let params = GhReposParams {
            host: account.host.clone(),
            login: account.login.clone(),
            query: (!query.is_empty()).then(|| query.clone()),
            limit: Some(100),
            page: Some(1),
        };
        dialog.repos_generation += 1;
        let (instance, generation) = (dialog.instance, dialog.repos_generation);
        dialog.form.begin_repo_search();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.gh_repos(None, params).await;
            this.update(cx, |shell, cx| {
                // A closed or reopened dialog, another source or account, a newer request, or more
                // typing: the answer is not the repositories the person should see.
                let Some(dialog) = shell.dialogs.add_project.as_mut() else {
                    return;
                };
                if dialog.instance != instance
                    || dialog.form.source != AddProjectSource::GitHub
                    || dialog.repos_generation != generation
                    || dialog.form.account.as_ref() != Some(&account)
                    || dialog.form.repo_query.trim() != query
                {
                    return;
                }
                match result {
                    Ok(list) => dialog.form.apply_repos(list.repos),
                    Err(refusal) => dialog.form.refuse_repos(refusal.message()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A chosen repository: the one the clone uses. Any earlier refusal is cleared (SW-10).
    pub(super) fn choose_add_project_repo(&mut self, full_name: &str, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            dialog.form.choose_repo(full_name);
            cx.notify();
        }
    }

    /// Sends the form. The local source asks the service first whether the path is a Git repository: a plain
    /// folder waits for the warning (WS-31), anything else goes to `project.add`. The GitHub source clones
    /// the chosen repository with the chosen account (SW-10); both stay open and busy until the answer.
    pub(super) fn submit_add_project(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(dialog)) =
            (self.service.clone(), self.dialogs.add_project.as_mut())
        else {
            return;
        };
        match dialog.form.source {
            AddProjectSource::GitHub => {
                let Some(params) = dialog.form.clone_params() else {
                    return;
                };
                dialog.form.begin();
                self.sync_add_project_busy(cx);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = handle.clone_project(params).await;
                    this.update(cx, |shell, cx| shell.finish_add_project(result, cx))
                        .ok();
                })
                .detach();
            }
            AddProjectSource::Local => {
                let Some(params) = dialog.form.params() else {
                    return;
                };
                dialog.form.begin();
                self.sync_add_project_busy(cx);
                cx.notify();
                cx.spawn(async move |this, cx| {
                    match handle.inspect_project(params.path.clone()).await {
                        Ok(found)
                            if found.kind == ProjectKind::Folder && found.registered.is_none() =>
                        {
                            this.update(cx, |shell, cx| {
                                shell.warn_about_plain_folder(params.path, cx)
                            })
                            .ok();
                        }
                        // A repository, a folder already added, or an answer this build cannot read: `project.add` decides.
                        _ => {
                            let result = handle.add_project(params).await;
                            this.update(cx, |shell, cx| shell.finish_add_project(result, cx))
                                .ok();
                        }
                    }
                })
                .detach();
            }
        }
    }

    /// Locks the fields the form was sent with while its call is out, and unlocks them once it
    /// answers (SW-10): the path, the repository search and the account picker. The source switch,
    /// the repository list and Browse read `form.busy` when drawn.
    fn sync_add_project_busy(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialogs.add_project.as_ref() else {
            return;
        };
        let busy = dialog.form.busy;
        dialog
            .path
            .update(cx, |field, cx| field.set_disabled(busy, cx));
        dialog
            .repo_search
            .update(cx, |field, cx| field.set_disabled(busy, cx));
        dialog.account.update(cx, |picker, cx| {
            picker.set_disabled(busy, busy.then(|| "A project is being added.".into()), cx)
        });
    }

    /// The folder is not a Git repository: the add waits on the warning, and nothing is added yet (WS-31).
    fn warn_about_plain_folder(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            dialog.form.hold_plain_folder(path);
        }
        self.sync_add_project_busy(cx);
        cx.notify();
    }

    /// Continue without Git: the held folder is added as a plain folder, the one add the warning allows (WS-31).
    pub(super) fn continue_add_project_without_git(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(dialog)) =
            (self.service.clone(), self.dialogs.add_project.as_mut())
        else {
            return;
        };
        let Some(params) = dialog.form.continue_without_git() else {
            return;
        };
        self.sync_add_project_busy(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.add_project(params).await;
            this.update(cx, |shell, cx| shell.finish_add_project(result, cx))
                .ok();
        })
        .detach();
    }

    /// Initialize Git in the warning (WS-31): the folder is added as a folder project, then `project.init_git` turns it
    /// into a git project. A refused init removes that folder again, so nothing is added and the warning keeps the reason.
    pub(super) fn initialize_plain_folder_git(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(dialog)) =
            (self.service.clone(), self.dialogs.add_project.as_mut())
        else {
            return;
        };
        let Some(path) = dialog.form.plain_folder.clone() else {
            return;
        };
        dialog.form.begin();
        let icon = dialog.form.icon.clone();
        self.sync_add_project_busy(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let folder = handle
                .add_project(ProjectAddParams {
                    icon,
                    path,
                    name: None,
                    kind: Some(ProjectKind::Folder),
                    workspaces_root: None,
                })
                .await;
            let result = match folder {
                Ok(folder) => match handle.init_git_project(folder.id.clone()).await {
                    Ok(project) => Ok(project),
                    Err(refusal) => {
                        let _ = handle
                            .remove_project(ProjectRemoveParams {
                                project: folder.id,
                                forget_workspaces: false,
                            })
                            .await;
                        Err(refusal)
                    }
                },
                Err(refusal) => Err(refusal),
            };
            this.update(cx, |shell, cx| shell.finish_add_project(result, cx))
                .ok();
        })
        .detach();
    }

    /// Cancel on the warning: nothing is added, and the path form comes back with the path still typed (WS-31).
    pub(super) fn cancel_plain_folder(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            dialog.form.cancel_plain_folder();
        }
        cx.notify();
    }

    /// A new project closes the dialog and becomes the project of the page with no workspace.
    /// For a git project when `workspace_in_place` is enabled, automatically registers the root
    /// directory as an initial in-place workspace in the background. A refusal keeps the dialog
    /// open with its reason shown.
    pub(super) fn finish_add_project(
        &mut self,
        result: Result<Project, Refusal>,
        cx: &mut Context<Self>,
    ) {
        self.note_refusal(result.as_ref().err());
        match result {
            Ok(project) => {
                let is_git = project.kind == ProjectKind::Git;
                let project_id = project.id.clone();
                self.dialogs.add_project = None;
                self.home_project = Some(ProjectChoice::Project(project_id.clone()));
                self.home_details.reset_for_project();
                if is_git
                    && self.store.read(cx).state().workspace_in_place
                    && let Some(handle) = self.service.clone()
                {
                    let params = WorkspaceCreateParams {
                        project: project_id,
                        name: String::new(),
                        branch: None,
                        base: None,
                        existing_branch: false,
                        refresh_base: false,
                        path: None,
                        request_id: None,
                        no_setup: true,
                        unique_name: false,
                        name_generated: false,
                        in_place: true,
                        startup_agent: None,
                    };
                    cx.spawn(async move |_, _| {
                        let _ = handle.create_workspace(params).await;
                    })
                    .detach();
                }
            }
            Err(refusal) => {
                if let Some(dialog) = self.dialogs.add_project.as_mut() {
                    dialog.form.refused(&refusal);
                    if let Some(message) = dialog.form.path_error.clone() {
                        dialog
                            .path
                            .update(cx, |field, cx| field.set_error(Some(message.into()), cx));
                    }
                }
                self.sync_add_project_busy(cx);
            }
        }
        cx.notify();
    }

    /// Opens or closes the Add a project dialog's icon grid.
    pub(super) fn set_add_project_icon_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            dialog.form.set_icon_open(open);
            cx.notify();
        }
    }

    /// Chooses the dialog's icon: a bundled one, Reset for the service's own detection, or a PNG the person picks.
    pub(super) fn choose_add_project_icon(
        &mut self,
        choice: ProjectIconChoice,
        cx: &mut Context<Self>,
    ) {
        match choice {
            ProjectIconChoice::Lucide(name) => self.set_add_project_icon(
                Some(massorca_protocol::methods::projects::ProjectIcon::Lucide {
                    name: name.to_owned(),
                    color: None,
                }),
                cx,
            ),
            ProjectIconChoice::Reset => self.set_add_project_icon(None, cx),
            ProjectIconChoice::Upload => self.upload_add_project_icon(cx),
        }
    }

    fn set_add_project_icon(
        &mut self,
        icon: Option<massorca_protocol::methods::projects::ProjectIcon>,
        cx: &mut Context<Self>,
    ) {
        if let Some(dialog) = self.dialogs.add_project.as_mut() {
            dialog.form.choose_icon(icon);
            cx.notify();
        }
    }

    /// Reads the PNG the person picks as the dialog's icon; a file that is not one keeps the grid open with its reason.
    fn upload_add_project_icon(&self, cx: &mut Context<Self>) {
        let picked = self.path_picker.pick(PickKind::File, cx);
        cx.spawn(async move |this, cx| {
            let Some(path) = picked.await else {
                return;
            };
            let read = read_icon_file(&path);
            let _ = this.update(cx, |shell, cx| match read {
                Ok(icon) => shell.set_add_project_icon(Some(icon), cx),
                Err(reason) => {
                    if let Some(dialog) = shell.dialogs.add_project.as_mut() {
                        dialog.form.refuse_icon(reason);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Closes the add-project dialog unless its call is out.
    pub(super) fn close_add_project(&mut self, cx: &mut Context<Self>) {
        if self
            .dialogs
            .add_project
            .as_ref()
            .is_some_and(|dialog| !dialog.form.busy)
        {
            self.dialogs.add_project = None;
            cx.notify();
        }
    }

    /// The Status bar's visibility menu: a checkable row per item under a heading (StatusBar
    /// spec). Choosing a row shows or hides that item for this window.
    pub(super) fn open_status_menu(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = visibility_menu_items(self.model.snapshot().service_status.is_some());
        let mut entries = vec![MenuEntry::Group("Status bar items".into())];
        let mut rows = vec![None];
        for item in items {
            let shown = self.model.status_items().is_shown(item);
            entries.push(MenuItem::new(item.label()).checked(shown).into());
            rows.push(Some(item));
        }
        self.open_menu(
            entries,
            MenuTarget::StatusItems(rows),
            OverlayLayer::Page,
            at,
            window,
            cx,
        );
    }

    /// Opens the right-click context menu of a project row in the Sidebar.
    pub(super) fn open_project_context_menu(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.store.read(cx).state().project(&project_id).cloned() else {
            return;
        };
        let entries = vec![
            MenuItem::new("New session")
                .icon(IconName::MessageSquare)
                .into(),
            MenuItem::new("Copy name").icon(IconName::Copy).into(),
            MenuItem::new("Edit").icon(IconName::Pencil).into(),
            MenuItem::new("Show in file explorer")
                .icon(IconName::Folder)
                .into(),
            MenuEntry::Separator,
            MenuItem::new("Delete project")
                .icon(IconName::Trash2)
                .destructive()
                .into(),
        ];
        let rows = vec![
            Some(ProjectContextAction::NewSession),
            Some(ProjectContextAction::CopyName),
            Some(ProjectContextAction::Edit),
            Some(ProjectContextAction::ShowInExplorer),
            None,
            Some(ProjectContextAction::Delete),
        ];
        self.open_menu(
            entries,
            MenuTarget::ProjectContext {
                id: project.id,
                name: project.name,
                path: project.path,
                rows,
            },
            OverlayLayer::Page,
            window.mouse_position(),
            window,
            cx,
        );
    }

    pub(super) fn open_menu(
        &mut self,
        entries: Vec<MenuEntry>,
        target: MenuTarget,
        layer: OverlayLayer,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let menu = cx.new(|cx| MenuView::new(entries, window, cx).with_layer(layer));
        let subscription =
            cx.subscribe_in(&menu, window, |shell, _, event: &MenuEvent, window, cx| {
                let menu = shell.dialogs.menu.take();
                if let (MenuEvent::Chosen(choice), Some(menu)) = (event, menu) {
                    shell.menu_chosen(menu.target, *choice, window, cx);
                }
                cx.notify();
            });
        self.dialogs.menu = Some(OpenMenu {
            menu,
            at,
            target,
            _subscription: subscription,
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn menu_chosen_for_test(
        &mut self,
        target: MenuTarget,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu_chosen(target, MenuChoice { row, child: None }, window, cx);
    }

    fn menu_chosen(
        &mut self,
        target: MenuTarget,
        choice: MenuChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row = choice.row;
        match target {
            MenuTarget::StatusItems(rows) => {
                if let Some(item) = rows.get(row).copied().flatten() {
                    self.model.toggle_status_item(item);
                }
            }
            MenuTarget::Workspace { id, rows } => {
                if let Some(action) = chosen_workspace_item(&rows, row, choice.child) {
                    self.run_workspace_action(&id, action, cx);
                }
            }
            MenuTarget::Session {
                session,
                workspace,
                rows,
            } => {
                if let Some(SessionMenuRow::Item(action)) = rows.get(row).copied() {
                    self.run_session_action(session.as_deref(), &workspace, action, cx);
                }
            }
            MenuTarget::RemoteSession {
                host,
                session,
                rows,
                path,
            } => {
                if let Some(SessionMenuRow::Item(action)) = rows.get(row).copied() {
                    self.run_remote_session_action(&host, &session, path.as_deref(), action, cx);
                }
            }
            MenuTarget::StartProject(choices) => match choices.get(row).cloned().flatten() {
                Some(ProjectMenuChoice::Project(choice)) => self.open_start_project(choice, cx),
                Some(ProjectMenuChoice::AddProject) => self.open_add_project(window, cx),
                None => {}
            },
            MenuTarget::HomeProject(choices) => match choices.get(row).cloned().flatten() {
                Some(ProjectMenuChoice::Project(choice)) => {
                    self.home_project = Some(choice);
                    self.home_details.reset_for_project();
                }
                Some(ProjectMenuChoice::AddProject) => self.open_add_project(window, cx),
                // A row that is off, such as "No project" before the service offers it, stands for nothing.
                None => {}
            },
            MenuTarget::MarketplaceItem { item, rows } => {
                if let Some(action) = rows.get(row).copied() {
                    self.run_item_menu(item, action, cx);
                }
            }
            MenuTarget::TeamProject {
                team,
                project,
                rows,
            } => {
                if let Some(action) = rows.get(row).copied().flatten() {
                    self.run_project_menu_action(team, project, action, window, cx);
                }
            }
            MenuTarget::WorkAdd(kinds) => {
                if let Some(kind) = kinds.get(row).copied() {
                    self.work_action(
                        massorca_ui::components::work_panel_tabs::WorkTabsAction::New(kind),
                        window,
                        cx,
                    );
                }
            }
            MenuTarget::ProjectContext {
                id,
                name,
                path,
                rows,
            } => {
                if let Some(action) = rows.get(row).copied().flatten() {
                    match action {
                        ProjectContextAction::NewSession => {
                            self.open_create_start_for_project(id, window, cx);
                        }
                        ProjectContextAction::CopyName => {
                            cx.write_to_clipboard(ClipboardItem::new_string(name));
                        }
                        ProjectContextAction::Edit => {
                            self.open_project_edit(&id, window, cx);
                        }
                        ProjectContextAction::ShowInExplorer => {
                            cx.open_with_system(Path::new(&path));
                        }
                        ProjectContextAction::Delete => {
                            self.open_project_remove(&id, cx);
                        }
                    }
                }
            }
        }
    }

    /// Opens the remove flow for a workspace the store knows.
    /// Opens the confirm that deletes a session the store knows (Delete session…, A97).
    fn open_delete_session(&mut self, session: &str, cx: &mut Context<Self>) {
        let flow = {
            let state = self.store.read(cx).state();
            let Some(agent) = state.agents.iter().find(|agent| agent.id == session) else {
                return;
            };
            let Some(workspace) = state.workspace(&agent.workspace_id) else {
                return;
            };
            let title = agent
                .title
                .clone()
                .or_else(|| workspace.branch.clone())
                .unwrap_or_else(|| workspace.name.clone());
            let (descendant_count, any_descendant_running) =
                count_descendant_sessions(&state.agents, session);
            let running = agent.execution.state != TerminalState::Exited || any_descendant_running;
            SessionDeleteFlow::new(
                session,
                title,
                running,
                workspace.kind != WorkspaceKind::Folder,
            )
            .with_descendant_count(descendant_count)
        };
        if self.dialogs.delete_session.is_none() {
            self.dialogs.delete_session = Some(flow);
            cx.notify();
        }
    }

    /// Closes the delete confirm unless a call is out.
    pub(super) fn close_session_delete(&mut self, cx: &mut Context<Self>) {
        if self
            .dialogs
            .delete_session
            .as_ref()
            .is_some_and(|flow| !flow.busy())
        {
            self.dialogs.delete_session = None;
            cx.notify();
        }
    }

    /// The worktree option of the delete confirm. The flow ignores it once the call is out.
    pub(super) fn set_session_delete_remove_workspace(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(flow) = self.dialogs.delete_session.as_mut() {
            flow.set_remove_workspace(on);
            cx.notify();
        }
    }

    /// The delete confirm's action: sends the forget its stage asks for. A plain refusal closes the confirm.
    pub(super) fn confirm_session_delete(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(flow)) =
            (self.service.clone(), self.dialogs.delete_session.as_mut())
        else {
            return;
        };
        if !flow.confirm() {
            if matches!(flow.stage(), SessionDeleteStage::Refused { .. }) {
                self.close_session_delete(cx);
            }
            return;
        }
        let params = flow.params();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.agent_forget(params).await.map(|_| ());
            this.update(cx, |shell, cx| shell.finish_session_delete(result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_session_delete(&mut self, result: Result<(), Refusal>, cx: &mut Context<Self>) {
        if let Some(flow) = self.dialogs.delete_session.as_mut()
            && flow.answered(result)
        {
            // The row leaves the Sidebar once the service's forget reaches the store.
            self.dialogs.delete_session = None;
        }
        cx.notify();
    }

    pub(super) fn open_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self
            .store
            .read(cx)
            .state()
            .workspace(id)
            .map(|workspace| workspace.name.clone());
        if let (Some(name), None) = (name, &self.dialogs.remove) {
            self.dialogs.remove = Some(RemoveFlow::new(id, name));
            cx.notify();
        }
    }

    pub(super) fn close_remove(&mut self, cx: &mut Context<Self>) {
        if self
            .dialogs
            .remove
            .as_ref()
            .is_some_and(|flow| !flow.busy())
        {
            self.dialogs.remove = None;
            cx.notify();
        }
    }

    /// The remove dialog's action: retries with the waiver its stage asks for, or closes a plain
    /// refusal.
    pub(super) fn confirm_remove(&mut self, cx: &mut Context<Self>) {
        let (Some(handle), Some(flow)) = (self.service.clone(), self.dialogs.remove.as_mut())
        else {
            return;
        };
        if !flow.confirm() {
            if matches!(flow.stage(), RemoveStage::Refused { .. }) {
                self.close_remove(cx);
            }
            return;
        }
        let params = flow.params();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = handle.remove_workspace(params).await.map(|_| ());
            this.update(cx, |shell, cx| shell.finish_remove(result, cx))
                .ok();
        })
        .detach();
    }

    fn finish_remove(&mut self, result: Result<(), Refusal>, cx: &mut Context<Self>) {
        if let Some(flow) = self.dialogs.remove.as_mut()
            && flow.answered(result)
        {
            // The row leaves the Sidebar when the service's removal event arrives.
            self.dialogs.remove = None;
        }
        cx.notify();
    }
}

/// Counts all descendant sessions of `root_id` by `parent_id` and reports whether any descendant is still live.
fn count_descendant_sessions(
    agents: &[massorca_protocol::methods::agents::AgentSession],
    root_id: &str,
) -> (usize, bool) {
    let mut visited = std::collections::HashSet::from([root_id]);
    let mut queue = std::collections::VecDeque::from([root_id]);
    let mut count = 0usize;
    let mut any_running = false;
    while let Some(parent_id) = queue.pop_front() {
        for candidate in agents {
            // Unlisted descendants (hidden workers, side questions) are not counted, as the Sidebar does not list them.
            if candidate.parent_id.as_deref() == Some(parent_id)
                && !candidate.unlisted
                && visited.insert(candidate.id.as_str())
            {
                count += 1;
                if candidate.execution.state != TerminalState::Exited {
                    any_running = true;
                }
                queue.push_back(candidate.id.as_str());
            }
        }
    }
    (count, any_running)
}

#[cfg(test)]
mod descendant_tests {
    use massorca_protocol::methods::terminals::TerminalState;

    use super::count_descendant_sessions;
    use crate::service::fixtures::agent;

    #[test]
    fn unlisted_descendants_are_not_counted_nor_make_the_session_running() {
        let root = agent("root", "w1", 10);
        let mut listed = agent("listed", "w1", 20);
        listed.parent_id = Some("root".into());
        listed.execution.state = TerminalState::Exited;
        let mut worker = agent("worker", "w2", 30);
        worker.parent_id = Some("root".into());
        worker.unlisted = true;
        let mut nested_worker = agent("nested", "w3", 40);
        nested_worker.parent_id = Some("listed".into());
        nested_worker.unlisted = true;
        assert_eq!(
            count_descendant_sessions(&[root, listed, worker, nested_worker], "root"),
            (1, false)
        );
    }
}
