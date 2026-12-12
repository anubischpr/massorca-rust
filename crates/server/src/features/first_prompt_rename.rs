//! The first-prompt rename (decision 0118): the first prompt of a session names the session itself (with a human-readable
//! 2-6 word title preserving the prompt's language and capitalization) and, independently, names its generated workspace
//! once (with an ASCII slug via `workspace.rename`, decision 0111). The decision tables live in [`Titles`]; title
//! generation runs in the background so no prompt waits for it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};

use massorca_core_agents::oneshot::{TitleRequest, title_timeout};
use massorca_core_agents::title::{derive_human_title, title_slug};
use massorca_core_agents::{PromptDelivered, PromptListener};
use massorca_core_store::{WorkspaceKind, WorkspaceState};
use massorca_protocol::methods::agents::AgentSession;
use massorca_protocol::methods::events::{ChangeEvent, TOPIC_WORKSPACE_UPDATED};
use massorca_protocol::methods::workspaces::WorkspaceRenameParams;
use massorca_protocol::{ErrorBody, codes};
use tokio::runtime::Handle;

use crate::context::AppState;
use crate::features::workspace_domain::{core_setting, for_mutation_in};
use crate::store_blocking;

/// The setting that turns the rename off (decision 0118).
const SETTING: &str = "workspaces.rename_from_first_prompt";

/// Where a workspace or session stands in the first-prompt rename.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// A title run is in flight; `retry` says it is the session's one retry.
    Pending { session: String, retry: bool },
    /// A run failed for `session`, whose next prompt may retry once.
    Failed { session: String },
    /// Decided: renamed, refused for good, or left alone. No later prompt renames it.
    Settled,
}

/// A session that may name itself and/or its workspace, as the service last saw it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Known {
    workspace: String,
    kind: String,
    model: Option<String>,
    prompted: bool,
    may_name_workspace: bool,
}

/// A title run that one prompt starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    session: String,
    workspace: String,
    kind: String,
    model: Option<String>,
    prompt: String,
    rename_workspace: bool,
    workspace_retry: bool,
    rename_session: bool,
    session_retry: bool,
    /// When the prompt was the session's first and workspace rename did not start, records whether
    /// another run is still deciding the workspace name (`true`) or it was already decided (`false`).
    workspace_held: Option<bool>,
}

/// What a prompt does to the title of its session and workspace.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The session is not tracked: it is unknown, unlisted, or a delegated child.
    Untracked,
    /// The prompt starts a title run for the session, its workspace, or both.
    Start(Run),
    /// Nothing starts. `first` says the prompt was its session's first; `busy` says a run is still deciding the workspace name.
    Held {
        first: bool,
        workspace: String,
        busy: bool,
    },
}

/// The decoupled decision tables: session rename stages (keyed by `session_id`) and workspace rename stages (keyed by `workspace_id`).
#[derive(Debug, Default)]
pub(crate) struct Titles {
    sessions: HashMap<String, Known>,
    workspace_stages: HashMap<String, Stage>,
    session_stages: HashMap<String, Stage>,
}

impl Titles {
    /// Records a session that may name itself and/or its workspace; delegated children and unlisted sessions are skipped.
    /// `model` replaces the known one when given. `seen` says the session predates this run (or started outside
    /// `note_started`), so it does not trigger a workspace rename, while still allowing untitled session rename.
    #[expect(
        clippy::too_many_arguments,
        reason = "tracks session/workspace eligibility fields in a pure decision table"
    )]
    fn learn(
        &mut self,
        id: &str,
        workspace: &str,
        kind: &str,
        child: bool,
        unlisted: bool,
        titled: bool,
        model: Option<String>,
        seen: bool,
    ) {
        if child || unlisted {
            return;
        }
        let known = self.sessions.entry(id.to_owned()).or_insert_with(|| Known {
            workspace: workspace.to_owned(),
            kind: kind.to_owned(),
            model: None,
            prompted: seen,
            may_name_workspace: !seen,
        });
        if model.is_some() {
            known.model = model;
        }
        if titled {
            self.session_stages
                .entry(id.to_owned())
                .or_insert(Stage::Settled);
        }
    }

    /// Decides a prompt delivered to `session`: independently schedules workspace rename (keyed by `workspace_id`)
    /// and session rename (keyed by `session_id`).
    fn prompt(&mut self, session: &str, prompt: &str) -> Step {
        let Some(clean_prompt) = normalize_title_prompt(prompt) else {
            return Step::Untracked;
        };
        let Some(known) = self.sessions.get_mut(session) else {
            return Step::Untracked;
        };
        let first = !known.prompted;
        known.prompted = true;
        let workspace = known.workspace.clone();
        let kind = known.kind.clone();
        let model = known.model.clone();
        let may_name_workspace = known.may_name_workspace;

        let (rename_workspace, workspace_retry, ws_busy, workspace_held) =
            match self.workspace_stages.get(&workspace) {
                None if first && may_name_workspace => {
                    self.workspace_stages.insert(
                        workspace.clone(),
                        Stage::Pending {
                            session: session.to_owned(),
                            retry: false,
                        },
                    );
                    (true, false, false, None)
                }
                Some(Stage::Failed { session: failed }) if failed == session => {
                    self.workspace_stages.insert(
                        workspace.clone(),
                        Stage::Pending {
                            session: session.to_owned(),
                            retry: true,
                        },
                    );
                    (true, true, false, None)
                }
                stage => {
                    let busy = matches!(stage, Some(Stage::Pending { .. }));
                    (false, false, busy, first.then_some(busy))
                }
            };

        let (rename_session, session_retry) = match self.session_stages.get(session) {
            None => {
                self.session_stages.insert(
                    session.to_owned(),
                    Stage::Pending {
                        session: session.to_owned(),
                        retry: false,
                    },
                );
                (true, false)
            }
            Some(Stage::Failed { session: failed }) if failed == session => {
                self.session_stages.insert(
                    session.to_owned(),
                    Stage::Pending {
                        session: session.to_owned(),
                        retry: true,
                    },
                );
                (true, true)
            }
            _ => (false, false),
        };

        if rename_workspace || rename_session {
            Step::Start(Run {
                session: session.to_owned(),
                workspace,
                kind,
                model,
                prompt: clean_prompt,
                rename_workspace,
                workspace_retry,
                rename_session,
                session_retry,
                workspace_held,
            })
        } else {
            Step::Held {
                first,
                busy: ws_busy,
                workspace,
            }
        }
    }

    /// Records where `workspace` stands after a run.
    fn settle_workspace(&mut self, workspace: &str, stage: Stage) {
        self.workspace_stages.insert(workspace.to_owned(), stage);
    }

    /// Records where `session` stands after a run.
    fn settle_session(&mut self, session: &str, stage: Stage) {
        self.session_stages.insert(session.to_owned(), stage);
    }
}

/// Extracts the clean title-worthy prompt text, stripping `/massorca:*` command tokens so titles reflect the user's
/// objective rather than slash boilerplate. Returns `None` for empty prompts or bare `/massorca:*` commands.
fn normalize_title_prompt(prompt: &str) -> Option<String> {
    if let Some(cmd) = crate::features::workspace_commands::parse_workspace_command(prompt) {
        return (!cmd.objective.is_empty()).then_some(cmd.objective);
    }
    let trimmed = prompt.trim();
    (!trimmed.is_empty()).then(|| prompt.to_owned())
}

/// The title table behind a lock, held only while a prompt is decided.
#[derive(Debug, Default)]
pub(crate) struct TitleBook(Mutex<Titles>);

impl TitleBook {
    fn with<T>(&self, call: impl FnOnce(&mut Titles) -> T) -> T {
        let mut titles = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        call(&mut titles)
    }
}

/// Records a started session and decides its first prompt, when the start carries one.
pub(crate) fn note_started(
    state: &Arc<AppState>,
    session: &AgentSession,
    model: Option<String>,
    prompt: Option<&str>,
) {
    let titled = session
        .title
        .as_deref()
        .is_some_and(|title| !title.trim().is_empty());
    let step = state.first_prompt_titles.with(|titles| {
        titles.learn(
            &session.id,
            &session.workspace_id,
            &session.kind,
            session.parent_id.is_some(),
            session.unlisted,
            titled,
            model,
            false,
        );
        prompt.map(|text| titles.prompt(&session.id, text))
    });
    if let Some(step) = step {
        act(state, step, &Handle::current());
    }
}

/// Decides a prompt of the person that reached a session (decision 0118). Both the handler's and the queue's deliveries
/// reach it through the prompt listener, so it only decides: a title run goes to `handle`.
pub(crate) fn delivered(state: &Arc<AppState>, handle: &Handle, prompt: &PromptDelivered) {
    let step = state.first_prompt_titles.with(|titles| {
        // A session not seen in `note_started` does not trigger a workspace rename,
        // while session rename still runs if the stored session is untitled and not unlisted.
        titles.learn(
            &prompt.session,
            &prompt.workspace,
            &prompt.kind,
            prompt.child,
            false,
            false,
            None,
            true,
        );
        titles.prompt(&prompt.session, &prompt.text)
    });
    act(state, step, handle);
}

/// The prompt listener the service registers before it builds the state, which the listener reaches once built.
pub(crate) fn prompt_listener(
    state: Arc<OnceLock<Weak<AppState>>>,
    handle: Handle,
) -> PromptListener {
    Box::new(move |prompt| {
        if let Some(state) = state.get().and_then(Weak::upgrade) {
            delivered(&state, &handle, &prompt);
        }
    })
}

/// Logs a held workspace prompt that is its session's first, and starts a title run on `handle`.
fn act(state: &Arc<AppState>, step: Step, handle: &Handle) {
    match step {
        Step::Untracked => {}
        Step::Held { first: false, .. } => {}
        Step::Held {
            first: true,
            workspace,
            busy,
        } => {
            log_workspace_held(&workspace, busy);
        }
        Step::Start(run) => {
            if let Some(busy) = run.workspace_held {
                log_workspace_held(&run.workspace, busy);
            }
            handle.spawn(title_run(Arc::clone(state), run));
        }
    }
}

fn log_workspace_held(workspace: &str, busy: bool) {
    if busy {
        tracing::info!(
            "first-prompt rename of workspace {workspace} left its name: an earlier prompt is still deciding it"
        );
    } else {
        tracing::info!(
            "first-prompt rename of workspace {workspace} left its name: an earlier prompt already decided it"
        );
    }
}

/// What one title run did to a target's name (workspace or session).
enum Outcome {
    Renamed(String),
    /// A definitive refusal or a setting that is off: no later prompt renames it.
    Settled(String),
    /// A failure that the session's next prompt may retry once.
    Failed(String),
}

struct RunOutcomes {
    workspace: Option<Outcome>,
    session: Option<Outcome>,
}

/// One title run: names the session and/or workspace or leaves them, logs outcomes and settles both tables.
async fn title_run(state: Arc<AppState>, run: Run) {
    let outcomes = name_from_prompt(&state, &run).await;
    let workspace = run.workspace.as_str();
    let session = run.session.as_str();

    let ws_stage = outcomes.workspace.map(|outcome| match outcome {
        Outcome::Renamed(name) => {
            tracing::info!("first-prompt rename of workspace {workspace} named it {name}");
            Stage::Settled
        }
        Outcome::Settled(reason) => {
            tracing::info!("first-prompt rename of workspace {workspace} left its name: {reason}");
            Stage::Settled
        }
        Outcome::Failed(code) if run.workspace_retry => {
            tracing::warn!(
                "first-prompt rename of workspace {workspace} failed again with {code}; it is not retried"
            );
            Stage::Settled
        }
        Outcome::Failed(code) => {
            tracing::warn!(
                "first-prompt rename of workspace {workspace} failed with {code}; the next prompt of session {session} retries once"
            );
            Stage::Failed {
                session: run.session.clone(),
            }
        }
    });

    let sess_stage = outcomes.session.map(|outcome| match outcome {
        Outcome::Renamed(name) => {
            tracing::info!("first-prompt rename of session {session} named it {name}");
            Stage::Settled
        }
        Outcome::Settled(reason) => {
            tracing::info!("first-prompt rename of session {session} left its name: {reason}");
            Stage::Settled
        }
        Outcome::Failed(code) if run.session_retry => {
            tracing::warn!(
                "first-prompt rename of session {session} failed again with {code}; it is not retried"
            );
            Stage::Settled
        }
        Outcome::Failed(code) => {
            tracing::warn!(
                "first-prompt rename of session {session} failed with {code}; its next prompt retries once"
            );
            Stage::Failed {
                session: run.session.clone(),
            }
        }
    });

    state.first_prompt_titles.with(|titles| {
        if let Some(stage) = ws_stage {
            titles.settle_workspace(workspace, stage);
        }
        if let Some(stage) = sess_stage {
            titles.settle_session(session, stage);
        }
    });
}

/// Checks eligibility for session and workspace renames, generates a human-readable title (with fallback across
/// oneshot-capable kinds or deterministic derivation), renames the session live, and renames a generated workspace
/// using an ASCII slug.
async fn name_from_prompt(state: &Arc<AppState>, run: &Run) -> RunOutcomes {
    match core_setting(state, SETTING).await {
        Ok(value) if value.as_bool() == Some(false) => {
            return RunOutcomes {
                workspace: run
                    .rename_workspace
                    .then(|| Outcome::Settled("the setting is off".to_owned())),
                session: run
                    .rename_session
                    .then(|| Outcome::Settled("the setting is off".to_owned())),
            };
        }
        Ok(_) => {}
        Err(error) => {
            return RunOutcomes {
                workspace: run
                    .rename_workspace
                    .then(|| Outcome::Failed(error.code.clone())),
                session: run.rename_session.then_some(Outcome::Failed(error.code)),
            };
        }
    }

    let mut ws_outcome: Option<Outcome> = None;
    let mut ws_target: Option<Option<String>> = None;
    if run.rename_workspace {
        let id = run.workspace.clone();
        match store_blocking::run(state, move |store| store.get_workspace(&id)).await {
            Ok(Some(row)) if !row.name_generated => {
                ws_outcome = Some(Outcome::Settled("a name a person gave".to_owned()));
            }
            Ok(Some(row)) if row.state == WorkspaceState::Removing => {
                ws_outcome = Some(Outcome::Settled(
                    "the workspace is being removed".to_owned(),
                ));
            }
            Ok(Some(row)) => {
                let expected_branch = match row.kind {
                    WorkspaceKind::Worktree => row.branch,
                    WorkspaceKind::Folder => None,
                };
                ws_target = Some(expected_branch);
            }
            Ok(None) => {
                ws_outcome = Some(Outcome::Settled("the workspace is gone".to_owned()));
            }
            Err(error) => {
                ws_outcome = Some(Outcome::Failed(error.code));
            }
        }
    }

    let mut sess_outcome: Option<Outcome> = None;
    let mut need_session = false;
    if run.rename_session {
        let id = run.session.clone();
        match store_blocking::run(state, move |store| store.get_agent_session(&id)).await {
            Ok(Some(row)) if row.unlisted => {
                sess_outcome = Some(Outcome::Settled("the session is unlisted".to_owned()));
            }
            Ok(Some(row)) if row.parent_id.is_some() => {
                sess_outcome = Some(Outcome::Settled(
                    "the session is a delegated child".to_owned(),
                ));
            }
            Ok(Some(row))
                if row
                    .title
                    .as_deref()
                    .is_some_and(|title| !title.trim().is_empty()) =>
            {
                sess_outcome = Some(Outcome::Settled(
                    "the session already has a title".to_owned(),
                ));
            }
            Ok(Some(_)) => {
                need_session = true;
            }
            Ok(None) => {
                sess_outcome = Some(Outcome::Settled("the session is gone".to_owned()));
            }
            Err(error) => {
                sess_outcome = Some(Outcome::Failed(error.code));
            }
        }
    }

    if ws_target.is_none() && !need_session {
        return RunOutcomes {
            workspace: ws_outcome,
            session: sess_outcome,
        };
    }

    let request = TitleRequest {
        kind: run.kind.clone(),
        account: None,
        model: run.model.clone(),
        prompt: run.prompt.clone(),
        reply: None,
    };
    let agents = state.agents.clone();
    let req_for_human = request.clone();
    let generated = match tokio::task::spawn_blocking(move || {
        agents.generate_human_title(req_for_human, title_timeout())
    })
    .await
    {
        Ok(Ok(title)) => Ok(title),
        Ok(Err(error)) => Err(ErrorBody::from(error).code),
        Err(_) => Err(codes::INTERNAL.to_owned()),
    };

    match generated {
        Ok(generated) => {
            if need_session {
                sess_outcome =
                    Some(rename_session_if_untitled(state, &run.session, &generated.title).await);
            }
            if let Some(expected_branch) = ws_target {
                let slug = match title_slug(&generated.title) {
                    Some(slug) => Ok(slug),
                    None => {
                        let agents = state.agents.clone();
                        match tokio::task::spawn_blocking(move || {
                            agents.generate_title(request, title_timeout())
                        })
                        .await
                        {
                            Ok(Ok(slug)) => Ok(slug),
                            Ok(Err(error)) => Err(ErrorBody::from(error).code),
                            Err(_) => Err(codes::INTERNAL.to_owned()),
                        }
                    }
                };
                ws_outcome = Some(match slug {
                    Ok(slug) => {
                        rename_workspace_to_slug(state, &run.workspace, slug, expected_branch).await
                    }
                    Err(code) => Outcome::Failed(code),
                });
            }
        }
        Err(code) => {
            if ws_target.is_some() {
                ws_outcome = Some(Outcome::Failed(code.clone()));
            }
            if need_session {
                if run.session_retry
                    && let Some(fallback) = derive_human_title(&run.prompt)
                {
                    sess_outcome =
                        Some(rename_session_if_untitled(state, &run.session, &fallback).await);
                } else {
                    sess_outcome = Some(Outcome::Failed(code));
                }
            }
        }
    }

    RunOutcomes {
        workspace: ws_outcome,
        session: sess_outcome,
    }
}

/// Renames `session` to `human_title` only if the session still exists, is not unlisted, and still has an empty title.
async fn rename_session_if_untitled(
    state: &Arc<AppState>,
    session: &str,
    human_title: &str,
) -> Outcome {
    let id = session.to_owned();
    match store_blocking::run(state, move |store| store.get_agent_session(&id)).await {
        Ok(Some(row)) if row.unlisted => {
            return Outcome::Settled("the session is unlisted".to_owned());
        }
        Ok(Some(row))
            if row
                .title
                .as_deref()
                .is_some_and(|title| !title.trim().is_empty()) =>
        {
            return Outcome::Settled("the session already has a title".to_owned());
        }
        Ok(None) => return Outcome::Settled("the session is gone".to_owned()),
        Ok(Some(_)) => {}
        Err(error) => return Outcome::Failed(error.code),
    }

    let agents = state.agents.clone();
    let session_id = session.to_owned();
    let title = human_title.to_owned();
    match tokio::task::spawn_blocking(move || agents.rename(&session_id, &title)).await {
        Ok(Ok(renamed)) => {
            Outcome::Renamed(renamed.title.unwrap_or_else(|| human_title.to_owned()))
        }
        Ok(Err(error)) => Outcome::Failed(ErrorBody::from(error).code),
        Err(_) => Outcome::Failed(codes::INTERNAL.to_owned()),
    }
}

/// Renames a generated workspace to `slug` via `workspace.rename` (decision 0111) and publishes `TOPIC_WORKSPACE_UPDATED`.
async fn rename_workspace_to_slug(
    state: &Arc<AppState>,
    workspace: &str,
    slug: String,
    expected_branch: Option<String>,
) -> Outcome {
    let domain = match for_mutation_in(state).await {
        Ok(domain) => domain,
        Err(error) => return Outcome::Failed(error.code),
    };
    let params = WorkspaceRenameParams {
        workspace: workspace.to_owned(),
        name: slug,
        from_generated: true,
        expected_branch,
    };
    match tokio::task::spawn_blocking(move || domain.rename_from_first_prompt(params)).await {
        Ok(Ok(renamed)) => {
            state.events.publish(ChangeEvent {
                topic: TOPIC_WORKSPACE_UPDATED.to_owned(),
                id: renamed.id.clone(),
            });
            Outcome::Renamed(renamed.name)
        }
        Ok(Err(error)) => match error.code() {
            code @ (codes::WORKSPACE_NAME_NOT_GENERATED
            | codes::WORKSPACE_BRANCH_PUBLISHED
            | codes::WORKSPACE_BRANCH_CHANGED) => Outcome::Settled(code.to_owned()),
            code => Outcome::Failed(code.to_owned()),
        },
        Err(_) => Outcome::Failed(codes::INTERNAL.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learn(titles: &mut Titles, session: &str, workspace: &str) {
        titles.learn(session, workspace, "fake", false, false, false, None, false);
    }

    #[test]
    fn the_first_prompt_of_an_undecided_workspace_starts_both_workspace_and_session_rename() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        match titles.prompt("s1", "Fix the bug") {
            Step::Start(run) => {
                assert!(run.rename_workspace);
                assert!(run.rename_session);
                assert!(!run.workspace_retry);
                assert!(!run.session_retry);
            }
            other => panic!("expected Start, got {other:?}"),
        }
    }

    #[test]
    fn a_later_prompt_of_the_same_session_starts_nothing_and_is_not_first() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        titles.prompt("s1", "Fix the bug");
        assert_eq!(
            titles.prompt("s1", "again"),
            Step::Held {
                first: false,
                workspace: "w1".to_owned(),
                busy: true,
            }
        );
    }

    #[test]
    fn a_second_session_renames_itself_even_while_workspace_rename_is_in_flight() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        learn(&mut titles, "s2", "w1");
        titles.prompt("s1", "Fix the bug");
        match titles.prompt("s2", "Other task") {
            Step::Start(run) => {
                assert!(
                    !run.rename_workspace,
                    "workspace is still being decided by s1"
                );
                assert!(run.rename_session, "second session still renames itself");
                assert_eq!(run.workspace_held, Some(true));
            }
            other => panic!("expected session-only Start, got {other:?}"),
        }
    }

    #[test]
    fn a_second_session_renames_itself_in_an_already_settled_workspace() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        titles.prompt("s1", "Fix the bug");
        titles.settle_workspace("w1", Stage::Settled);
        titles.settle_session("s1", Stage::Settled);

        learn(&mut titles, "s2", "w1");
        match titles.prompt("s2", "Write release notes") {
            Step::Start(run) => {
                assert!(
                    !run.rename_workspace,
                    "settled workspace is never renamed again"
                );
                assert!(
                    run.rename_session,
                    "second session still gets its own title"
                );
                assert_eq!(run.workspace_held, Some(false));
            }
            other => panic!("expected session-only Start, got {other:?}"),
        }
        // Once s2 settles, a later prompt starts nothing.
        titles.settle_session("s2", Stage::Settled);
        assert_eq!(
            titles.prompt("s2", "Follow up"),
            Step::Held {
                first: false,
                workspace: "w1".to_owned(),
                busy: false,
            }
        );
    }

    #[test]
    fn a_titled_second_session_in_a_settled_workspace_is_held() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        titles.prompt("s1", "Fix the bug");
        titles.settle_workspace("w1", Stage::Settled);
        titles.settle_session("s1", Stage::Settled);

        titles.learn("s2", "w1", "fake", false, false, true, None, false);
        assert_eq!(
            titles.prompt("s2", "Other"),
            Step::Held {
                first: true,
                workspace: "w1".to_owned(),
                busy: false,
            }
        );
    }

    #[test]
    fn a_failed_run_retries_once_on_its_own_sessions_next_prompt_only() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        learn(&mut titles, "s2", "w1");
        titles.prompt("s1", "Fix the bug");
        titles.settle_workspace(
            "w1",
            Stage::Failed {
                session: "s1".to_owned(),
            },
        );
        titles.settle_session(
            "s1",
            Stage::Failed {
                session: "s1".to_owned(),
            },
        );
        // s2 cannot retry w1's failed workspace rename, though s2 renames itself.
        match titles.prompt("s2", "Other") {
            Step::Start(run) => {
                assert!(!run.rename_workspace);
                assert!(run.rename_session);
                assert_eq!(run.workspace_held, Some(false));
            }
            other => panic!("expected session-only Start for s2, got {other:?}"),
        }
        match titles.prompt("s1", "Retry") {
            Step::Start(run) => {
                assert!(run.rename_workspace && run.workspace_retry, "{run:?}");
                assert!(run.rename_session && run.session_retry, "{run:?}");
            }
            other => panic!("the retry should start, got {other:?}"),
        }
        assert!(matches!(
            titles.prompt("s1", "Again"),
            Step::Held { busy: true, .. }
        ));
    }

    #[test]
    fn a_failed_retry_settles_the_workspace_and_session() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        titles.prompt("s1", "Fix the bug");
        titles.settle_workspace(
            "w1",
            Stage::Failed {
                session: "s1".to_owned(),
            },
        );
        titles.settle_session(
            "s1",
            Stage::Failed {
                session: "s1".to_owned(),
            },
        );
        titles.prompt("s1", "Retry");
        titles.settle_workspace("w1", Stage::Settled);
        titles.settle_session("s1", Stage::Settled);
        assert!(matches!(
            titles.prompt("s1", "Third"),
            Step::Held { busy: false, .. }
        ));
    }

    #[test]
    fn a_session_from_before_this_run_skips_workspace_rename_but_can_rename_untitled_session() {
        let mut titles = Titles::default();
        titles.learn("old", "w1", "fake", false, false, false, None, true);
        match titles.prompt("old", "Fix the bug") {
            Step::Start(run) => {
                assert!(
                    !run.rename_workspace,
                    "pre-existing session must not rename workspace"
                );
                assert!(
                    run.rename_session,
                    "untitled session still checks session rename"
                );
            }
            other => panic!("expected session-only Start, got {other:?}"),
        }
    }

    #[test]
    fn a_delegated_child_and_unlisted_session_are_never_tracked() {
        let mut titles = Titles::default();
        titles.learn("child", "w1", "fake", true, false, false, None, false);
        assert_eq!(titles.prompt("child", "Do it"), Step::Untracked);

        titles.learn("side-q", "w1", "fake", false, true, false, None, false);
        assert_eq!(titles.prompt("side-q", "Quick question"), Step::Untracked);
    }

    #[test]
    fn a_model_given_at_start_is_kept_when_a_later_session_read_has_none() {
        let mut titles = Titles::default();
        titles.learn(
            "s1",
            "w1",
            "fake",
            false,
            false,
            false,
            Some("big".to_owned()),
            false,
        );
        titles.learn("s1", "w1", "fake", false, false, false, None, true);
        match titles.prompt("s1", "Fix") {
            Step::Start(run) => assert_eq!(run.model.as_deref(), Some("big")),
            other => panic!("the first prompt should start, got {other:?}"),
        }
    }

    #[test]
    fn workspace_commands_strip_slash_token_and_bare_commands_do_not_consume_first_prompt() {
        let mut titles = Titles::default();
        learn(&mut titles, "s1", "w1");
        match titles.prompt("s1", "/massorca:swarm explore auth deadlock") {
            Step::Start(run) => {
                assert!(run.rename_workspace);
                assert!(run.rename_session);
                assert_eq!(run.prompt, "explore auth deadlock");
            }
            other => panic!("expected Start with clean objective, got {other:?}"),
        }

        // Bare `/massorca:swarm` without an objective leaves `prompted = false` so the real prompt still renames.
        learn(&mut titles, "s2", "w2");
        assert_eq!(titles.prompt("s2", "/massorca:swarm"), Step::Untracked);
        match titles.prompt("s2", "Fix login timeout") {
            Step::Start(run) => {
                assert!(run.rename_workspace);
                assert!(run.rename_session);
                assert_eq!(run.prompt, "Fix login timeout");
            }
            other => panic!("expected Start after bare slash command, got {other:?}"),
        }
    }
}
