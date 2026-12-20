//! The "Add a project" form as plain state (decision 0028): the path typed, whether the call is out,
//! where a refusal shows, and the warning for a folder that is not a Git repository (WS-31). The service
//! picks the project's name.

use massorca_protocol::methods::hosted_review::HostedReviewSignedIn;
use massorca_protocol::methods::hosted_services::{GhAccount, GhAccountsStatus, GhRepo};
use massorca_protocol::methods::projects::{
    GithubAccountRef, ProjectAddParams, ProjectCloneParams, ProjectIcon, ProjectKind,
};

use crate::model::workspace_flow::{DialogCopy, DialogKind};
use crate::service::Refusal;
use massorca_ui::components::list_row::{ListMove, move_index};

/// The project menu's last row, which opens the dialog (A38).
pub const ADD_PROJECT_LABEL: &str = "Add a project\u{2026}";

/// The project menu's caption when the host has no project yet (A38).
pub const NO_PROJECTS_LABEL: &str = "No projects on This PC yet";

/// The warning before a folder that is not a Git repository is added (WS-31): what it loses, and the
/// action that adds it without Git. "Initialize Git" is offered when the service runs git init (`project-init-git/1`).
pub fn plain_folder_copy() -> DialogCopy {
    DialogCopy {
        kind: DialogKind::Confirm,
        title: "This folder is not a Git repository".to_owned(),
        body: "Add it as a plain folder and work in it as it is.".to_owned(),
        loss: vec![
            "Worktrees, branches and Source control need Git.".to_owned(),
            "Child sessions run in this folder, not in their own worktrees.".to_owned(),
        ],
        action: "Continue without Git",
    }
}

/// Where the project comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AddProjectSource {
    #[default]
    Local,
    GitHub,
}

/// What the GitHub repository results area shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepoListState {
    /// No signed-in GitHub account is chosen yet.
    NoAccount,
    /// A repository search is waiting out its debounce or is in flight.
    Searching { has_previous: bool },
    /// The last repository search failed; the owner can retry.
    Error,
    /// The search completed with no repositories.
    Empty,
    /// Repositories shown when nothing is typed yet.
    BrowseResults,
    /// Repositories matching a typed search query.
    SearchResults,
}

/// The form's state: the typed path, where a refusal is shown, and the folder the warning is about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddProjectForm {
    pub source: AddProjectSource,
    /// Signed-in `gh` accounts only. Tokens are never part of this state.
    pub accounts: Vec<GhAccount>,
    pub accounts_loading: bool,
    pub accounts_loaded: bool,
    pub accounts_error: Option<String>,
    pub account: Option<GithubAccountRef>,
    pub repo_query: String,
    pub repos: Vec<GhRepo>,
    pub repos_loading: bool,
    pub repos_error: Option<String>,
    /// A changed query whose search has not gone out yet (the debounce): the list shown is the
    /// previous query's, so it is not a choice.
    pub repo_query_pending: bool,
    /// An account load that leaving GitHub abandoned: coming back reads the accounts again.
    pub accounts_interrupted: bool,
    /// A repository search (or a debounced one) that leaving GitHub abandoned: coming back
    /// searches again.
    pub repos_interrupted: bool,
    pub repo: Option<GhRepo>,
    /// Keyboard-highlighted row index in `repos`.
    pub repo_active: Option<usize>,
    pub path: String,
    pub busy: bool,
    /// A refusal about the path, shown under the path field.
    pub path_error: Option<String>,
    /// Any other refusal, shown in the dialog.
    pub error: Option<String>,
    /// A folder that is not a Git repository, held until the person continues without Git or cancels.
    pub plain_folder: Option<String>,
    /// The icon the project is added with; `None` leaves it to the service, which detects one from the folder's files.
    pub icon: Option<ProjectIcon>,
    /// Whether the icon grid is open.
    pub icon_open: bool,
    /// Why the last uploaded icon was refused, shown under the grid until the next choice.
    pub icon_refusal: Option<String>,
}

pub fn account_key(account: &GhAccount) -> String {
    format!("{}/{}", account.host, account.login)
}

impl AddProjectForm {
    pub fn can_submit(&self) -> bool {
        !self.busy
            && !self.path.trim().is_empty()
            && match self.source {
                AddProjectSource::Local => true,
                AddProjectSource::GitHub => self.account.is_some() && self.repo.is_some(),
            }
    }

    pub fn set_source(&mut self, source: AddProjectSource) {
        if self.source == AddProjectSource::GitHub && source != AddProjectSource::GitHub {
            // The answers of the loads still out are dropped, so nothing would clear their flags.
            if self.accounts_loading {
                self.accounts_loading = false;
                self.accounts_interrupted = true;
            }
            if self.repos_loading || self.repo_query_pending {
                self.repos_loading = false;
                self.repo_query_pending = false;
                self.repos_interrupted = true;
            }
        }
        self.source = source;
        self.error = None;
        self.path_error = None;
        self.plain_folder = None;
    }

    /// The `project.add` params for the typed path and the chosen icon. The name and the kind are left to the service.
    pub fn params(&self) -> Option<ProjectAddParams> {
        (self.source == AddProjectSource::Local && self.can_submit()).then(|| ProjectAddParams {
            icon: self.icon.clone(),
            path: self.path.trim().to_owned(),
            name: None,
            kind: None,
            workspaces_root: None,
        })
    }

    /// The `project.clone` params for the chosen account, repository, destination, and icon.
    pub fn clone_params(&self) -> Option<ProjectCloneParams> {
        (self.source == AddProjectSource::GitHub && self.can_submit()).then(|| ProjectCloneParams {
            url: self.repo.as_ref().expect("checked above").clone_url.clone(),
            path: self.path.trim().to_owned(),
            name: None,
            workspaces_root: None,
            icon: self.icon.clone(),
            account: self.account.clone(),
        })
    }

    /// A repository search waiting out its debounce was cancelled: coming back searches again.
    pub fn interrupt_repo_search(&mut self) {
        self.repos_interrupted = true;
    }

    /// Whether the GitHub source must read the accounts: never read, or abandoned mid-load.
    pub fn needs_accounts_load(&self) -> bool {
        !self.accounts_loading && (!self.accounts_loaded || self.accounts_interrupted)
    }

    /// Whether the GitHub source must search the chosen account's repositories again.
    pub fn needs_repos_load(&self) -> bool {
        self.account.is_some() && !self.repos_loading && self.repos_interrupted
    }

    pub fn begin_accounts(&mut self) {
        self.accounts_loading = true;
        self.accounts_interrupted = false;
        self.accounts_error = None;
    }

    pub fn apply_accounts(&mut self, status: GhAccountsStatus) {
        self.accounts = status
            .accounts
            .into_iter()
            .filter(|account| account.signed_in == HostedReviewSignedIn::Yes)
            .collect();
        self.accounts_loading = false;
        self.accounts_loaded = true;
        self.accounts_error = None;
        if self.account.as_ref().is_some_and(|chosen| {
            !self
                .accounts
                .iter()
                .any(|account| account.host == chosen.host && account.login == chosen.login)
        }) {
            self.account = None;
            self.repo = None;
            self.repo_active = None;
            self.repos.clear();
            self.repos_loading = false;
            self.repo_query_pending = false;
            self.repos_error = None;
        }
    }

    pub fn refuse_accounts(&mut self, message: String) {
        self.accounts_loading = false;
        self.accounts_error = Some(message);
    }

    pub fn choose_account(&mut self, key: &str) {
        self.account = self
            .accounts
            .iter()
            .find(|account| account_key(account) == key)
            .map(|account| GithubAccountRef {
                host: account.host.clone(),
                login: account.login.clone(),
            });
        self.repo = None;
        self.repo_active = None;
        self.repos.clear();
        self.repos_loading = false;
        self.repo_query_pending = false;
        self.repos_error = None;
        self.error = None;
    }

    pub fn set_repo_query(&mut self, query: String) {
        self.repo_query = query;
        self.repo = None;
        self.repo_active = None;
        self.repo_query_pending = self.account.is_some();
        self.repos_error = None;
    }

    /// Whether the list shown is about to be replaced: a search waits out its debounce or is out.
    pub fn repo_search_pending(&self) -> bool {
        self.account.is_some() && (self.repo_query_pending || self.repos_loading)
    }

    /// Distinct state of the GitHub repository results area.
    pub fn repo_list_state(&self) -> RepoListState {
        if self.account.is_none() {
            RepoListState::NoAccount
        } else if self.repo_search_pending() {
            RepoListState::Searching {
                has_previous: !self.repos.is_empty(),
            }
        } else if self.repos_error.is_some() {
            RepoListState::Error
        } else if self.repos.is_empty() {
            RepoListState::Empty
        } else if self.repo_query.trim().is_empty() {
            RepoListState::BrowseResults
        } else {
            RepoListState::SearchResults
        }
    }

    pub fn begin_repo_search(&mut self) {
        self.repos_loading = true;
        self.repo_query_pending = false;
        self.repos_interrupted = false;
        self.repos_error = None;
    }

    /// The answer of a search: the chosen repository stays only while the new list still has it.
    pub fn apply_repos(&mut self, repos: Vec<GhRepo>) {
        if self
            .repo
            .as_ref()
            .is_some_and(|chosen| !repos.iter().any(|repo| repo.full_name == chosen.full_name))
        {
            self.repo = None;
        }
        self.repos = repos;
        self.repo_active = self.repo.as_ref().and_then(|chosen| {
            self.repos
                .iter()
                .position(|repo| repo.full_name == chosen.full_name)
        });
        self.repos_loading = false;
        self.repo_query_pending = false;
        self.repos_error = None;
    }

    pub fn refuse_repos(&mut self, message: String) {
        self.repos_loading = false;
        self.repo_query_pending = false;
        self.repo_active = None;
        self.repos_error = Some(message);
    }

    /// A row of the list is chosen; the list of a search being replaced, an errored search, or a
    /// running clone is not a choice.
    pub fn choose_repo(&mut self, full_name: &str) {
        if self.busy || self.repo_search_pending() || self.repos_error.is_some() {
            return;
        }
        if let Some((index, repo)) = self
            .repos
            .iter()
            .enumerate()
            .find(|(_, repo)| repo.full_name == full_name)
        {
            self.repo = Some(repo.clone());
            self.repo_active = Some(index);
        } else {
            self.repo = None;
        }
        self.error = None;
    }

    /// Moves the keyboard-highlighted repository row; ignored while busy, searching, errored, or empty.
    pub fn move_repo_active(&mut self, movement: ListMove) -> Option<usize> {
        if self.busy
            || self.repo_search_pending()
            || self.repos_error.is_some()
            || self.repos.is_empty()
        {
            return None;
        }
        let next = match self.repo_active {
            Some(current) => move_index(current, self.repos.len(), movement)?,
            None => match movement {
                ListMove::Next | ListMove::First => 0,
                ListMove::Previous | ListMove::Last => self.repos.len() - 1,
            },
        };
        self.repo_active = Some(next);
        Some(next)
    }

    /// Selects the keyboard-highlighted repository row, if any.
    pub fn choose_active_repo(&mut self) -> bool {
        if self.busy || self.repo_search_pending() || self.repos_error.is_some() {
            return false;
        }
        let Some(repo) = self
            .repo_active
            .and_then(|index| self.repos.get(index))
            .cloned()
        else {
            return false;
        };
        self.repo = Some(repo);
        self.error = None;
        true
    }

    /// Sends the form: busy until the service answers, with no earlier refusal shown.
    pub fn begin(&mut self) {
        self.busy = true;
        self.path_error = None;
        self.error = None;
    }

    /// Frees the form and shows the refusal where it belongs.
    pub fn refused(&mut self, refusal: &Refusal) {
        self.busy = false;
        match refusal {
            Refusal::PathProblem { message } => self.path_error = Some(message.clone()),
            other => self.error = Some(other.message()),
        }
    }

    /// The service found `path` is not a Git repository: nothing is added until the person decides (WS-31).
    pub fn hold_plain_folder(&mut self, path: String) {
        self.busy = false;
        self.plain_folder = Some(path);
    }

    /// Cancel on the warning: nothing is added, and the path stays in the field.
    pub fn cancel_plain_folder(&mut self) {
        self.plain_folder = None;
    }

    /// Chooses the icon the project is added with, or `None` to leave it to the service, and closes the grid.
    pub fn choose_icon(&mut self, icon: Option<ProjectIcon>) {
        self.icon = icon;
        self.icon_open = false;
        self.icon_refusal = None;
    }

    /// Opens or closes the icon grid.
    pub fn set_icon_open(&mut self, open: bool) {
        self.icon_open = open;
    }

    /// An uploaded icon was refused: the grid stays open with the reason under it.
    pub fn refuse_icon(&mut self, reason: String) {
        self.icon_refusal = Some(reason);
    }

    /// Continue without Git: the `project.add` params that register the held folder as a plain folder.
    pub fn continue_without_git(&mut self) -> Option<ProjectAddParams> {
        let path = self.plain_folder.take()?;
        self.begin();
        Some(ProjectAddParams {
            icon: self.icon.clone(),
            path,
            name: None,
            kind: Some(ProjectKind::Folder),
            workspaces_root: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use massorca_protocol::methods::hosted_review::HostedReviewProgram;

    fn github_account(login: &str) -> GhAccount {
        GhAccount {
            host: "github.com".into(),
            login: login.into(),
            protocol: Some("https".into()),
            active: false,
            signed_in: HostedReviewSignedIn::Yes,
            scopes: Vec::new(),
        }
    }

    fn github_repo() -> GhRepo {
        GhRepo {
            full_name: "acme/rocket".into(),
            owner: "acme".into(),
            name: "rocket".into(),
            private: false,
            fork: false,
            archived: false,
            description: None,
            default_branch: Some("main".into()),
            clone_url: "https://github.com/acme/rocket.git".into(),
            ssh_url: None,
            pushed_at: None,
        }
    }

    #[test]
    fn github_clone_requires_an_account_repository_and_destination() {
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            path: "  /repos/rocket  ".into(),
            ..AddProjectForm::default()
        };
        assert!(!form.can_submit());
        assert!(form.clone_params().is_none());

        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat")],
            diagnostic: String::new(),
        });
        form.choose_account("github.com/octocat");
        assert!(!form.can_submit(), "a repository is still required");

        form.apply_repos(vec![github_repo()]);
        form.choose_repo("acme/rocket");
        assert!(form.can_submit());
        let params = form.clone_params().expect("complete GitHub form");
        assert_eq!(params.url, "https://github.com/acme/rocket.git");
        assert_eq!(params.path, "/repos/rocket");
        assert_eq!(
            params.account,
            Some(GithubAccountRef {
                host: "github.com".into(),
                login: "octocat".into(),
            })
        );
        assert!(form.params().is_none(), "GitHub never uses project.add");
    }

    #[test]
    fn github_account_loading_lists_only_signed_in_accounts() {
        let mut signed_out = github_account("signed-out");
        signed_out.signed_in = HostedReviewSignedIn::No;
        let mut form = AddProjectForm::default();
        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat"), signed_out],
            diagnostic: String::new(),
        });
        assert_eq!(form.accounts, vec![github_account("octocat")]);
        assert!(form.accounts_loaded);
        assert!(!form.accounts_loading);
    }

    #[test]
    fn changing_account_or_query_clears_the_previous_repository_choice() {
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            path: "/repos/rocket".into(),
            ..AddProjectForm::default()
        };
        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat"), github_account("hubot")],
            diagnostic: String::new(),
        });
        form.choose_account("github.com/octocat");
        form.apply_repos(vec![github_repo()]);
        form.choose_repo("acme/rocket");
        form.set_repo_query("other".to_owned());
        assert_eq!(form.repo, None);
        assert!(!form.can_submit());
        form.choose_repo("acme/rocket");
        form.choose_account("github.com/hubot");
        assert_eq!(form.repo, None);
        assert!(form.repos.is_empty());
        assert_eq!(
            form.repo_query, "other",
            "the query stays for the new account"
        );
    }

    #[test]
    fn an_account_that_leaves_the_list_frees_the_repo_search_and_keeps_the_query() {
        let accounts = |logins: &[&str]| GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: logins.iter().map(|login| github_account(login)).collect(),
            diagnostic: String::new(),
        };
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            ..AddProjectForm::default()
        };
        form.apply_accounts(accounts(&["octocat", "hubot"]));
        form.choose_account("github.com/octocat");
        form.set_repo_query("rocket".to_owned());

        // A search still on its way is not left Searching once its account leaves the list.
        form.begin_repo_search();
        form.apply_accounts(accounts(&["hubot"]));
        assert_eq!(form.account, None);
        assert_eq!(form.repo, None);
        assert!(form.repos.is_empty());
        assert!(!form.repos_loading, "no stuck Searching state");
        assert_eq!(form.repos_error, None);
        assert_eq!(form.repo_query, "rocket", "the visible query stays");

        // A refusal the removed account's search left behind is cleared the same way.
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            ..AddProjectForm::default()
        };
        form.apply_accounts(accounts(&["octocat", "hubot"]));
        form.choose_account("github.com/octocat");
        form.set_repo_query("rocket".to_owned());
        form.refuse_repos("gh is offline.".to_owned());
        form.apply_accounts(accounts(&["hubot"]));
        assert_eq!(
            form.repos_error, None,
            "the removed account's refusal is cleared"
        );
        assert!(!form.repos_loading);
        assert_eq!(form.repo_query, "rocket");
    }

    #[test]
    fn new_search_results_keep_only_a_repository_they_still_list() {
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            path: "/repos/rocket".into(),
            ..AddProjectForm::default()
        };
        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat")],
            diagnostic: String::new(),
        });
        form.choose_account("github.com/octocat");
        form.apply_repos(vec![github_repo()]);
        form.choose_repo("acme/rocket");

        // A search in flight lists nothing to choose from yet: a click on the old list is ignored.
        form.begin_repo_search();
        form.choose_repo("acme/rocket");
        assert_eq!(form.repo, Some(github_repo()), "the choice before stays");
        form.apply_repos(vec![github_repo()]);
        assert_eq!(form.repo, Some(github_repo()), "still listed, still chosen");

        let mut other = github_repo();
        other.full_name = "acme/other".into();
        form.begin_repo_search();
        form.apply_repos(vec![other]);
        assert_eq!(
            form.repo, None,
            "a repository the new list lacks is dropped"
        );
        assert!(!form.can_submit());

        form.set_repo_query("x".into());
        form.begin_repo_search();
        form.choose_repo("acme/other");
        assert_eq!(form.repo, None, "no choice while the search is out");
    }

    #[test]
    fn repo_list_state_distinguishes_searching_browse_query_empty_and_error() {
        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            ..AddProjectForm::default()
        };
        assert_eq!(form.repo_list_state(), RepoListState::NoAccount);

        // Typing before choosing an account never leaves the dialog stuck searching.
        form.set_repo_query("rocket".into());
        assert!(!form.repo_search_pending());
        assert_eq!(form.repo_list_state(), RepoListState::NoAccount);

        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat")],
            diagnostic: String::new(),
        });
        form.repo_query.clear();
        form.choose_account("github.com/octocat");
        form.begin_repo_search();
        assert_eq!(
            form.repo_list_state(),
            RepoListState::Searching {
                has_previous: false
            }
        );

        form.apply_repos(vec![github_repo()]);
        assert_eq!(form.repo_list_state(), RepoListState::BrowseResults);

        // Immediately upon typing (during debounce), searching is active with previous results.
        form.set_repo_query("rocket".into());
        assert!(form.repo_search_pending());
        assert_eq!(
            form.repo_list_state(),
            RepoListState::Searching { has_previous: true }
        );

        // In-flight request keeps searching active with previous results.
        form.begin_repo_search();
        assert_eq!(
            form.repo_list_state(),
            RepoListState::Searching { has_previous: true }
        );

        form.apply_repos(vec![github_repo()]);
        assert_eq!(form.repo_list_state(), RepoListState::SearchResults);

        // Empty results state.
        form.begin_repo_search();
        form.apply_repos(Vec::new());
        assert_eq!(form.repo_list_state(), RepoListState::Empty);

        // Error state and retry back to searching.
        form.begin_repo_search();
        form.refuse_repos("gh timed out.".into());
        assert_eq!(form.repo_list_state(), RepoListState::Error);
        form.begin_repo_search();
        assert_eq!(
            form.repo_list_state(),
            RepoListState::Searching {
                has_previous: false
            }
        );
    }

    #[test]
    fn keyboard_navigation_moves_active_repo_and_selects_it_when_settled() {
        let mut second = github_repo();
        second.full_name = "acme/satellite".into();
        second.name = "satellite".into();

        let mut form = AddProjectForm {
            source: AddProjectSource::GitHub,
            ..AddProjectForm::default()
        };
        form.apply_accounts(GhAccountsStatus {
            program: HostedReviewProgram::Found,
            version: None,
            signed_in: HostedReviewSignedIn::Yes,
            accounts: vec![github_account("octocat")],
            diagnostic: String::new(),
        });
        form.choose_account("github.com/octocat");
        form.apply_repos(vec![github_repo(), second.clone()]);

        assert_eq!(form.repo_active, None);
        assert_eq!(form.move_repo_active(ListMove::Next), Some(0));
        assert_eq!(form.move_repo_active(ListMove::Next), Some(1));
        assert_eq!(form.move_repo_active(ListMove::Next), Some(1));
        assert_eq!(form.move_repo_active(ListMove::Previous), Some(0));
        assert_eq!(form.move_repo_active(ListMove::Last), Some(1));
        assert!(form.choose_active_repo());
        assert_eq!(form.repo, Some(second));

        // Searching or busy blocks keyboard navigation and selection.
        form.set_repo_query("rocket".into());
        assert_eq!(form.repo_active, None);
        assert_eq!(form.move_repo_active(ListMove::Next), None);
        assert!(!form.choose_active_repo());
    }

    #[test]
    fn an_empty_or_busy_form_cannot_be_sent() {
        let mut form = AddProjectForm::default();
        assert!(!form.can_submit());
        form.path = "   ".into();
        assert!(!form.can_submit());
        assert!(form.params().is_none());
        form.path = "/repo".into();
        assert!(form.can_submit());
        form.begin();
        assert!(!form.can_submit(), "a call is out");
    }

    #[test]
    fn the_params_send_the_trimmed_path_and_nothing_the_service_picks() {
        let form = AddProjectForm {
            path: "  /repo  ".into(),
            ..AddProjectForm::default()
        };
        let params = form.params().expect("the form can be sent");
        assert_eq!(params.path, "/repo");
        assert_eq!(params.name, None);
        assert_eq!(params.kind, None);
        assert_eq!(params.workspaces_root, None);
    }

    #[test]
    fn a_path_refusal_stays_under_the_field_and_frees_the_form() {
        let mut form = AddProjectForm {
            path: "/repo".into(),
            ..AddProjectForm::default()
        };
        form.begin();
        form.refused(&Refusal::PathProblem {
            message: "Not a Git repository.".into(),
        });
        assert!(!form.busy);
        assert_eq!(form.path_error.as_deref(), Some("Not a Git repository."));
        assert_eq!(form.error, None);
    }

    #[test]
    fn other_refusals_show_in_the_dialog() {
        let mut form = AddProjectForm {
            path: "/repo".into(),
            ..AddProjectForm::default()
        };
        form.begin();
        form.refused(&Refusal::unavailable(
            "The service cannot be reached right now.",
        ));
        assert_eq!(
            form.error.as_deref(),
            Some("The service cannot be reached right now.")
        );
        assert_eq!(form.path_error, None);
    }

    #[test]
    fn a_plain_folder_is_added_as_a_folder_only_on_continue() {
        let mut form = AddProjectForm {
            path: "/notes".into(),
            ..AddProjectForm::default()
        };
        form.begin();
        form.hold_plain_folder("/notes".into());
        assert!(!form.busy, "the add waits for the warning");
        assert_eq!(form.plain_folder.as_deref(), Some("/notes"));
        let params = form
            .continue_without_git()
            .expect("the held folder is added");
        assert_eq!(params.path, "/notes");
        assert_eq!(params.kind, Some(ProjectKind::Folder));
        assert!(form.busy, "the call is out");
        assert_eq!(form.plain_folder, None);
    }

    #[test]
    fn cancelling_the_warning_adds_nothing_and_keeps_the_path() {
        let mut form = AddProjectForm {
            path: "/notes".into(),
            ..AddProjectForm::default()
        };
        form.begin();
        form.hold_plain_folder("/notes".into());
        form.cancel_plain_folder();
        assert_eq!(form.plain_folder, None);
        assert_eq!(form.path, "/notes");
        assert!(form.params().is_some(), "the form can be sent again");
    }

    #[test]
    fn the_warning_names_what_a_folder_loses_and_what_continue_does() {
        let copy = plain_folder_copy();
        assert_eq!(copy.title, "This folder is not a Git repository");
        assert_eq!(copy.action, "Continue without Git");
        assert_eq!(copy.loss.len(), 2, "two losses are named");
    }

    fn lucide(name: &str) -> ProjectIcon {
        ProjectIcon::Lucide {
            name: name.to_owned(),
            color: None,
        }
    }

    #[test]
    fn the_params_send_the_icon_the_owner_chose_and_none_until_then() {
        let mut form = AddProjectForm {
            path: "/repo".into(),
            ..AddProjectForm::default()
        };
        let params = form.params().expect("the form can be sent");
        assert_eq!(params.icon, None, "the service detects an icon");
        form.choose_icon(Some(lucide("rocket")));
        let params = form.params().expect("the form can be sent");
        assert_eq!(params.icon, Some(lucide("rocket")));
    }

    #[test]
    fn choosing_an_icon_closes_the_grid_and_reset_leaves_the_icon_to_the_service() {
        let mut form = AddProjectForm {
            path: "/repo".into(),
            icon_open: true,
            icon_refusal: Some("The icon was not set.".into()),
            ..AddProjectForm::default()
        };
        form.choose_icon(Some(lucide("rocket")));
        assert!(!form.icon_open);
        assert_eq!(form.icon_refusal, None);
        form.choose_icon(None);
        assert_eq!(form.icon, None);
    }

    #[test]
    fn a_refused_upload_keeps_the_grid_open_with_its_reason() {
        let mut form = AddProjectForm {
            icon_open: true,
            ..AddProjectForm::default()
        };
        form.refuse_icon("The icon was not set: the file is not a PNG.".into());
        assert!(form.icon_open);
        assert_eq!(form.icon, None);
        assert_eq!(
            form.icon_refusal.as_deref(),
            Some("The icon was not set: the file is not a PNG.")
        );
    }

    #[test]
    fn a_plain_folder_is_added_with_the_icon_chosen_before_the_warning() {
        let mut form = AddProjectForm {
            path: "/notes".into(),
            ..AddProjectForm::default()
        };
        form.choose_icon(Some(lucide("notebook")));
        form.begin();
        form.hold_plain_folder("/notes".into());
        let params = form
            .continue_without_git()
            .expect("the held folder is added");
        assert_eq!(params.icon, Some(lucide("notebook")));
        assert_eq!(params.kind, Some(ProjectKind::Folder));
    }
}
