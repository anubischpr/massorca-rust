//! `task.start` (capability `teams/1`, decision 0072 and its amendment): makes the team's shared folder workspace, starts
//! the bot's agent there with the task as its prompt, and links the session only once the agent started. A failed start keeps the task Open
//! with the reason in `error`, and a session spawned but not linked is stopped.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use massorca_core_agents::{Agents, SecretGrant};
use massorca_core_store::{
    BotRow, Store, TASK_START_REQUEST_PREFIX, TASK_WORKTREE_REQUEST_PREFIX, TaskOutcome, TaskRow,
    TeamProjectRow, TeamRow, TeamSwarmWorkerRow, new_id, now_ms,
};
use massorca_core_workspace::{DomainError, Workspaces};
use massorca_protocol::methods::agents::AgentStartParams;
use massorca_protocol::methods::events::{
    ChangeEvent, TOPIC_PROJECT_ADDED, TOPIC_TASK_CHANGED, TOPIC_TEAM_CHANGED,
    TOPIC_TEAM_ROOM_CHANGED, TOPIC_TEAM_SWARM_CHANGED, TOPIC_WORKSPACE_CREATED,
};
use massorca_protocol::methods::projects::{ProjectAddParams, ProjectKind};
use massorca_protocol::methods::tasks::{self, Task, TaskRef};
use massorca_protocol::methods::workspaces::{Workspace, WorkspaceCreateParams};
use massorca_protocol::{ErrorBody, capabilities, codes};

use crate::context::{AppState, Registries, RequestCtx};
use crate::error::ServiceError;
use crate::features::agents::secret_grant;
use crate::features::workspace_domain::for_mutation;
use crate::owner::Owner;
use crate::permission::{Permission, Principal};
use crate::registry::RegistrationHandle;

use super::task::{removed, view_of};
use super::task_outcome::latch_at_link_with;
use super::task_state;
use super::team::ACCESS_FULL;
use super::{blocking, selectors, store_error};

/// The folder project that holds every team's folder, under the workspaces default root.
const TEAMS_FOLDER: &str = "bot-teams";
const TEAMS_PROJECT_NAME: &str = "Bot teams";

static START_GATE: Mutex<()> = Mutex::new(());

/// Failed starts in a row after which a task is refused until it is reopened (AUTO-16; pv96 trips at three).
const CIRCUIT_BREAK_FAILURES: u32 = 3;

/// Serialises task starts with the calls that read whether a task runs and then write: removal, done, reopen, a bot
/// change, and an agent resume, which can revive a task's session. One gate for every team: starts are short.
pub(crate) fn start_gate() -> MutexGuard<'static, ()> {
    START_GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn register(registries: &Registries) -> Result<Vec<RegistrationHandle>, ServiceError> {
    Ok(vec![registries.methods.register(
        Owner::Core,
        tasks::START,
        capabilities::TEAMS,
        Permission::Workspace,
        start,
    )?])
}

/// What a start attempt changed, so the handler publishes it whether the agent started or not.
#[derive(Default)]
pub(super) struct Changes {
    pub(super) project: Option<String>,
    pub(super) workspace: Option<String>,
    pub(super) task: Option<String>,
    /// Additional task ids created or settled in a batch (e.g. Swarm missions and cross-team delegation).
    pub(super) extra_tasks: Vec<String>,
    /// The team whose Conference room heard a task's outcome.
    pub(super) room: Option<String>,
    /// Additional teams whose rooms changed (e.g. cross-team delegation return).
    pub(super) extra_rooms: Vec<String>,
    /// Additional teams whose Swarm state changed (e.g. target team of cross-team delegation).
    pub(super) extra_swarms: Vec<String>,
    /// Teams whose overall metadata/board state changed (e.g. cross-team delegation launch/completion).
    pub(super) extra_teams: Vec<String>,
}

impl Changes {
    pub(super) fn add_task(&mut self, task_id: String) {
        if self.task.as_deref() == Some(task_id.as_str()) {
            return;
        }
        if self.task.is_none() {
            self.task = Some(task_id);
        } else if !self.extra_tasks.contains(&task_id) {
            self.extra_tasks.push(task_id);
        }
    }

    pub(super) fn add_room(&mut self, team_id: String) {
        if self.room.as_deref() == Some(team_id.as_str()) {
            return;
        }
        if self.room.is_none() {
            self.room = Some(team_id);
        } else if !self.extra_rooms.contains(&team_id) {
            self.extra_rooms.push(team_id);
        }
    }

    pub(super) fn add_swarm(&mut self, team_id: String) {
        if !self.extra_swarms.contains(&team_id) {
            self.extra_swarms.push(team_id);
        }
    }

    pub(super) fn add_team(&mut self, team_id: String) {
        if !self.extra_teams.contains(&team_id) {
            self.extra_teams.push(team_id);
        }
    }
}

/// Publishes what a start or a routine run changed. Called only after the change is committed.
pub(super) fn publish_changes(state: &AppState, changes: &Changes) {
    let changed = [
        (TOPIC_PROJECT_ADDED, &changes.project),
        (TOPIC_WORKSPACE_CREATED, &changes.workspace),
        (TOPIC_TASK_CHANGED, &changes.task),
        (TOPIC_TEAM_ROOM_CHANGED, &changes.room),
    ];
    for (topic, id) in changed {
        if let Some(id) = id {
            state.events.publish(ChangeEvent {
                topic: topic.to_owned(),
                id: id.clone(),
            });
        }
    }
    for id in &changes.extra_tasks {
        state.events.publish(ChangeEvent {
            topic: TOPIC_TASK_CHANGED.to_owned(),
            id: id.clone(),
        });
    }
    for id in &changes.extra_teams {
        state.events.publish(ChangeEvent {
            topic: TOPIC_TEAM_CHANGED.to_owned(),
            id: id.clone(),
        });
    }
    for id in &changes.extra_rooms {
        state.events.publish(ChangeEvent {
            topic: TOPIC_TEAM_ROOM_CHANGED.to_owned(),
            id: id.clone(),
        });
    }
    for id in &changes.extra_swarms {
        state.events.publish(ChangeEvent {
            topic: TOPIC_TEAM_SWARM_CHANGED.to_owned(),
            id: id.clone(),
        });
    }
}

async fn start(ctx: RequestCtx, params: TaskRef) -> Result<Task, ErrorBody> {
    let workspaces = for_mutation(&ctx).await?;
    // The run gets the vault's variables only when this caller could start an agent with them itself.
    let grant = secret_grant(&ctx);
    let principal = ctx.principal.clone();
    let (changes, result) = blocking(&ctx, move |store, agents| {
        let mut changes = Changes::default();
        let result = start_checked(
            store,
            agents,
            &workspaces,
            &principal,
            &params.task,
            grant,
            &mut changes,
        );
        Ok((changes, result))
    })
    .await?;
    publish_changes(&ctx.state, &changes);
    result
}

/// `task.start` for `principal`: an agent run's start is checked against the task's place before the task's worktree or
/// the team's folder is made, so a refused start creates nothing (decision 0191).
fn start_checked(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    principal: &Principal,
    selector: &str,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<Task, ErrorBody> {
    let row = selectors::task(store, selector)?;
    super::require_task_place_in_scope(store, principal, tasks::START, &row)?;
    start_task(store, agents, workspaces, selector, grant, changes)
}

/// Who runs a task: a permanent user bot or an ephemeral Swarm worker.
#[derive(Clone, Copy)]
pub(super) enum TaskActor<'a> {
    Bot(&'a BotRow),
    Worker(&'a TeamSwarmWorkerRow),
}

impl<'a> TaskActor<'a> {
    fn name(self) -> &'a str {
        match self {
            Self::Bot(bot) => &bot.name,
            Self::Worker(worker) => &worker.name,
        }
    }

    fn job(self) -> &'a str {
        match self {
            Self::Bot(bot) => &bot.job,
            Self::Worker(worker) => &worker.role,
        }
    }

    fn kind(self) -> &'a str {
        match self {
            Self::Bot(bot) => &bot.kind,
            Self::Worker(worker) => &worker.kind,
        }
    }

    fn model(self) -> Option<&'a str> {
        match self {
            Self::Bot(bot) => bot.model.as_deref(),
            Self::Worker(worker) => worker.model.as_deref(),
        }
    }

    fn effort(self) -> Option<&'a str> {
        match self {
            Self::Bot(bot) => bot.effort.as_deref(),
            Self::Worker(worker) => worker.effort.as_deref(),
        }
    }
}

pub(super) fn start_task(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    selector: &str,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<Task, ErrorBody> {
    start_task_inner(
        store, agents, workspaces, selector, None, false, grant, changes,
    )
    .map(|(task, _)| task)
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes actor override and secret grant into shared task startup helper"
)]
pub(super) fn start_swarm_task(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    selector: &str,
    actor: TaskActor<'_>,
    read_only: bool,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<(Task, Option<TaskOutcome>), ErrorBody> {
    start_task_inner(
        store,
        agents,
        workspaces,
        selector,
        Some(actor),
        read_only,
        grant,
        changes,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared task startup helper forwarding store, runtime handles, actor override, and deltas"
)]
fn start_task_inner(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    selector: &str,
    actor_override: Option<TaskActor<'_>>,
    force_read_only: bool,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<(Task, Option<TaskOutcome>), ErrorBody> {
    // One start at a time, so two starts for one bot cannot both find it free.
    let _gate = start_gate();
    let row = selectors::task(store, selector)?;
    if row.session_id.is_some() || row.outcome.is_some() {
        return Err(ErrorBody::new(
            codes::TASK_STARTED,
            format!(
                "task {} was already started; reopen it to start it again",
                row.id
            ),
        ));
    }
    // The circuit breaker (AUTO-16): after three failed starts in a row, only a reopen lets the task start again.
    if store.task_start_failures(&row.id).map_err(store_error)? >= CIRCUIT_BREAK_FAILURES {
        return Err(ErrorBody::new(
            codes::TASK_CIRCUIT_BROKEN,
            row.error.clone().unwrap_or_else(|| {
                format!("Circuit broken: task {} failed to start too often", row.id)
            }),
        ));
    }
    let team = selectors::team(store, &row.team_id)?;
    let owned_bot;
    let actor = match actor_override {
        Some(actor) => actor,
        None => {
            owned_bot = match row.bot_id.as_deref() {
                Some(bot) => selectors::bot(store, &team, bot)?,
                None => {
                    return Err(ErrorBody::new(
                        codes::TASK_NO_BOT,
                        format!("task {} has no bot; give it one before starting it", row.id),
                    ));
                }
            };
            TaskActor::Bot(&owned_bot)
        }
    };
    // Read before the attempt opens, so a refused mode leaves no attempt behind.
    let mode = if force_read_only {
        super::team_delegate::read_only_mode_of(agents, actor.kind())
    } else if let TaskActor::Bot(bot) = actor {
        super::team_delegate::child_mode(store, agents, &team, bot, &row)?
    } else {
        team_mode_for_kind(agents, &team, actor.kind())
    };
    let attempt = store
        .begin_task_start_attempt(&row.id, &new_id())
        .map_err(store_error)?
        .ok_or_else(removed)?;
    let stop = |session: &str| {
        agents
            .stop(session, true)
            .map(drop)
            .map_err(ErrorBody::from)
    };
    let place_res = if force_read_only {
        prepare_read_only(store, workspaces, &team, &row, changes)
    } else {
        prepare(store, workspaces, &team, &row, &attempt, changes)
    };
    let place = match place_res {
        Ok(place) => place,
        Err(error) => {
            // Nothing was spawned, so the attempt is settled.
            store
                .end_task_start_attempt(&row.id, &attempt)
                .map_err(store_error)?;
            return Err(record_failure(store, &row, error, changes)?);
        }
    };
    store
        .set_task_place(
            &row.id,
            &place.workspace.id,
            place.branch().map(String::as_str),
            now_ms(),
        )
        .map_err(store_error)?;
    changes.add_task(row.id.clone());
    let request = request_id(&row.id, &attempt);
    let project = match row.project_id.as_deref() {
        Some(id) => store.get_team_project(id).map_err(store_error)?,
        None => None,
    };
    let text = actor_prompt(
        &team,
        actor,
        &row,
        project.as_ref(),
        place.branch().map(String::as_str),
        Some(place.workspace.path.as_str()),
        force_read_only,
    );
    let session = match spawn_actor(
        agents,
        &place,
        mode,
        actor,
        &row,
        text,
        &request,
        force_read_only,
        grant,
    ) {
        Ok(session) => session,
        Err(error) => {
            return Err(after_failed_start(
                store, stop, &row, &attempt, &request, error, changes,
            )?);
        }
    };
    settle(store, stop, &row, &attempt, &session, changes)?;
    // Read after the link: a failure here is an error to the caller, never a reason to stop the linked run.
    let mut current = selectors::task(store, &row.id)?;
    let shown = task_state::load(agents, &current)?;
    // The agent may have finished before the link, when the listener could not find the task yet.
    let (latched, room) =
        latch_at_link_with(store, Some(agents), &current, &shown).map_err(store_error)?;
    let latched_outcome = if latched {
        changes.room = room;
        current = selectors::task(store, &current.id)?;
        current.outcome
    } else {
        None
    };
    Ok((view_of(&current, &shown), latched_outcome))
}

/// The agent request a start attempt is keyed by.
fn request_id(task: &str, attempt: &str) -> String {
    format!("{TASK_START_REQUEST_PREFIX}{task}:{attempt}")
}

/// A start that failed after its spawn point may have left a session; it is found by its request id and abandoned. When
/// none exists the attempt is settled. When the lookup fails the attempt is kept, so a retry names the same request.
fn after_failed_start(
    store: &Store,
    stop: impl FnOnce(&str) -> Result<(), ErrorBody>,
    row: &TaskRow,
    attempt: &str,
    request: &str,
    error: ErrorBody,
    changes: &mut Changes,
) -> Result<ErrorBody, ErrorBody> {
    match store.find_agent_session_by_request_id(request) {
        Ok(Some(spawned)) => abandon(store, stop, row, attempt, &spawned.id, error, changes),
        Ok(None) => {
            store
                .end_task_start_attempt(&row.id, attempt)
                .map_err(store_error)?;
            record_failure(store, row, error, changes)
        }
        Err(_) => record_failure(store, row, error, changes),
    }
}

/// Where a start runs a task.
struct Place {
    workspace: Workspace,
    /// The task has its own git worktree, so its result is that worktree's branch.
    own_worktree: bool,
}

impl Place {
    fn branch(&self) -> Option<&String> {
        self.workspace.branch.as_ref().filter(|_| self.own_worktree)
    }
}

fn resolve_task_project_id(
    store: &Store,
    team_id: &str,
    task: &TaskRow,
) -> Result<Option<String>, ErrorBody> {
    if let Some(id) = task.project_id.clone() {
        return Ok(Some(id));
    }
    let projects = store.list_team_projects(team_id).map_err(store_error)?;
    let combined = format!("{}\n{}", task.title, task.body);
    Ok(super::swarm_dispatch::project_id_for_brief(
        &combined, &projects,
    ))
}

fn prepare_read_only(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    task: &TaskRow,
    changes: &mut Changes,
) -> Result<Place, ErrorBody> {
    if let Some(workspace) = super::team_delegate::read_only_workspace(store, workspaces, task)? {
        return Ok(Place {
            workspace,
            own_worktree: false,
        });
    }
    if let Some(project_id) = resolve_task_project_id(store, &team.id, task)?
        && let Some(source) = store
            .get_team_project(&project_id)
            .map_err(store_error)?
            .and_then(|project| project.source_project_id)
        && let Some(project) =
            unless_missing(workspaces.show_project(&source), codes::PROJECT_NOT_FOUND)?
    {
        match project.kind {
            ProjectKind::Folder => {
                return Ok(Place {
                    workspace: linked_folder(workspaces, &project.id, &project.path, changes)?,
                    own_worktree: false,
                });
            }
            ProjectKind::Git => {
                if let Some(workspace) = linked_git_read_only(workspaces, &project, changes)? {
                    return Ok(Place {
                        workspace,
                        own_worktree: false,
                    });
                }
            }
            ProjectKind::Unknown => {}
        }
    }
    Ok(Place {
        workspace: team_folder(store, workspaces, team, changes)?,
        own_worktree: false,
    })
}

/// Finds or registers the project's in-place checkout workspace for read-only inspection (without creating a worktree).
fn linked_git_read_only(
    workspaces: &Workspaces,
    project: &massorca_protocol::methods::projects::Project,
    changes: &mut Changes,
) -> Result<Option<Workspace>, ErrorBody> {
    if let Some(existing) = workspaces
        .list_workspaces(Some(&project.id))?
        .into_iter()
        .find(|ws| ws.in_place && !ws.missing)
    {
        return Ok(Some(existing));
    }
    let make_params = |name: String| WorkspaceCreateParams {
        startup_agent: None,
        in_place: true,
        project: project.id.clone(),
        name,
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: None,
        no_setup: false,
        unique_name: false,
        name_generated: false,
    };
    let created = match workspaces.create_workspace(make_params(String::new())) {
        Ok(workspace) => workspace,
        Err(err) if err.code() == codes::WORKSPACE_NAME_TAKEN => {
            workspaces.create_workspace(make_params(format!("{}-checkout", project.name)))?
        }
        Err(err) => return Err(err.into()),
    };
    changes.workspace = Some(created.id.clone());
    Ok(Some(created))
}

/// The workspace the task runs in: its own worktree of a linked git project, a linked folder, or the team's folder when
/// the task's project links no source (or its source was removed).
fn prepare(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    task: &TaskRow,
    attempt: &str,
    changes: &mut Changes,
) -> Result<Place, ErrorBody> {
    if let Some(workspace) = super::team_delegate::read_only_workspace(store, workspaces, task)? {
        return Ok(Place {
            workspace,
            own_worktree: false,
        });
    }
    if let Some(place) = linked_place(store, workspaces, task, attempt, changes)? {
        return Ok(place);
    }
    Ok(Place {
        workspace: team_folder(store, workspaces, team, changes)?,
        own_worktree: false,
    })
}

/// The workspace of the task's linked project source, or `None` when the task has no project or it links no source.
fn linked_place(
    store: &Store,
    workspaces: &Workspaces,
    task: &TaskRow,
    attempt: &str,
    changes: &mut Changes,
) -> Result<Option<Place>, ErrorBody> {
    let Some(project_id) = resolve_task_project_id(store, &task.team_id, task)? else {
        return Ok(None);
    };
    let Some(source) = store
        .get_team_project(&project_id)
        .map_err(store_error)?
        .and_then(|project| project.source_project_id)
    else {
        return Ok(None);
    };
    let Some(project) = unless_missing(workspaces.show_project(&source), codes::PROJECT_NOT_FOUND)?
    else {
        return Ok(None);
    };
    let place = match project.kind {
        ProjectKind::Git => Place {
            workspace: task_worktree(workspaces, &project.id, task, attempt, changes)?,
            own_worktree: true,
        },
        ProjectKind::Folder => Place {
            workspace: linked_folder(workspaces, &project.id, &project.path, changes)?,
            own_worktree: false,
        },
        // A kind this build does not know runs in the team folder rather than guess how to share it.
        ProjectKind::Unknown => return Ok(None),
    };
    Ok(Some(place))
}

/// The task's own worktree, made the way delegation makes a child's: through the Workspaces entry, which picks the
/// project's base. Named after the task title and the attempt, so a retry of one attempt finds its worktree and a
/// later start makes a new one.
fn task_worktree(
    workspaces: &Workspaces,
    project: &str,
    task: &TaskRow,
    attempt: &str,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    let workspace = workspaces.create_workspace(WorkspaceCreateParams {
        startup_agent: None,
        in_place: false,
        project: project.to_owned(),
        name: worktree_name(&task.title, attempt),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: None,
        request_id: Some(format!(
            "{TASK_WORKTREE_REQUEST_PREFIX}{}:{attempt}",
            task.id
        )),
        no_setup: false,
        unique_name: false,
        name_generated: false,
    })?;
    changes.workspace = Some(workspace.id.clone());
    Ok(workspace)
}

/// A folder project's workspace at the project's own path, made when it has none; shared by several writers.
fn linked_folder(
    workspaces: &Workspaces,
    project: &str,
    path: &str,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    let found = workspaces
        .list_workspaces(Some(project))?
        .into_iter()
        .find(|workspace| workspace.path == path);
    let workspace = match found {
        Some(workspace) => workspace,
        None => {
            let workspace = workspaces.create_workspace(WorkspaceCreateParams {
                startup_agent: None,
                in_place: false,
                project: project.to_owned(),
                name: TEAMS_FOLDER.to_owned(),
                branch: None,
                base: None,
                existing_branch: false,
                refresh_base: false,
                path: None,
                request_id: Some(format!("team.linked_folder:{project}")),
                no_setup: false,
                unique_name: false,
                name_generated: false,
            })?;
            changes.workspace = Some(workspace.id.clone());
            workspace
        }
    };
    workspaces.share_writers(&workspace.id)?;
    Ok(workspace)
}

/// Longest title part of a task worktree's name.
const WORKTREE_SLUG_MAX_CHARS: usize = 40;

/// `<title slug>-<6 characters of the attempt>`, or `child-<6>` when the title has no letters or digits, as a delegated
/// child's worktree is named.
pub(crate) fn worktree_name(title: &str, attempt: &str) -> String {
    let mut slug = String::new();
    for ch in title.chars().map(fold_accent) {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug
        .trim_matches('-')
        .chars()
        .take(WORKTREE_SLUG_MAX_CHARS)
        .collect();
    let slug = slug.trim_end_matches('-');
    let suffix: String = attempt
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(6)
        .collect::<String>()
        .to_ascii_lowercase();
    if slug.is_empty() {
        format!("child-{suffix}")
    } else {
        format!("{slug}-{suffix}")
    }
}

/// The base letter of a common accented Latin letter; any other character as it is.
fn fold_accent(ch: char) -> char {
    match ch {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'Á' | 'À' | 'Â' | 'Ä' | 'Ã' | 'Å' => 'a',
        'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => 'u',
        'ñ' | 'Ñ' => 'n',
        'ç' | 'Ç' => 'c',
        'ý' | 'ÿ' | 'Ý' => 'y',
        other => other,
    }
}

/// The model and effort a bot's start names: its stored choices, each only while its kind still offers it. `agent.start`
/// refuses a model or effort the kind does not take, and a stale one would fail the whole start.
fn bot_options(
    agents: &Agents,
    kind: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let declared = agents
        .kinds()
        .kinds
        .into_iter()
        .find(|candidate| candidate.id == kind);
    let models: Vec<(String, Option<Vec<String>>)> = declared
        .as_ref()
        .and_then(|kind| kind.model.as_ref())
        .map(|declared| {
            declared
                .choices
                .iter()
                .map(|choice| (choice.id.clone(), choice.efforts.clone()))
                .collect()
        })
        .unwrap_or_default();
    let levels: Vec<String> = declared
        .as_ref()
        .and_then(|kind| kind.effort.as_ref())
        .map(|declared| {
            declared
                .levels
                .iter()
                .map(|level| level.id.clone())
                .collect()
        })
        .unwrap_or_default();
    offered_options(&models, &levels, model, effort)
}

/// The stored model and effort that the kind still offers: a model it no longer declares drops its level too, and a
/// level stays only when the kind declares it and the model accepts it (`None` accepts every level).
fn offered_options(
    models: &[(String, Option<Vec<String>>)],
    levels: &[String],
    model: Option<&str>,
    effort: Option<&str>,
) -> (Option<String>, Option<String>) {
    let declared = model.and_then(|model| models.iter().find(|(id, _)| id == model));
    let dropped = model.is_some() && declared.is_none();
    let kept_effort = effort
        .filter(|_| !dropped)
        .filter(|effort| levels.iter().any(|level| level == *effort))
        .filter(|effort| match declared {
            Some((_, Some(accepted))) => accepted.iter().any(|id| id == *effort),
            _ => true,
        });
    (
        declared.map(|(id, _)| id.clone()),
        kept_effort.map(str::to_owned),
    )
}

/// Starts the actor's agent. A failure here is a start that spawned nothing.
fn start_agent_session(
    agents: &Agents,
    params: AgentStartParams,
    grant: SecretGrant,
) -> Result<String, ErrorBody> {
    match agents.start_chat_session(params.clone(), grant) {
        Ok(session) => Ok(session.id),
        Err(err) if err.code == codes::AGENT_CHAT_UNSUPPORTED => {
            Ok(agents.start(params, grant)?.id)
        }
        Err(err) => Err(err.into()),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "passes task metadata, actor, prompt, and secret grant to agent start"
)]
fn spawn_actor(
    agents: &Agents,
    place: &Place,
    mode: Option<String>,
    actor: TaskActor<'_>,
    task: &TaskRow,
    prompt: String,
    request: &str,
    read_only: bool,
    grant: SecretGrant,
) -> Result<String, ErrorBody> {
    let (model, effort) = bot_options(agents, actor.kind(), actor.model(), actor.effort());
    start_agent_session(
        agents,
        AgentStartParams {
            account: None,
            workspace: Some(place.workspace.id.clone()),
            kind: actor.kind().to_owned(),
            prompt: Some(prompt),
            args: Vec::new(),
            env: BTreeMap::new(),
            read_only,
            title: Some(task.title.clone()),
            cols: None,
            rows: None,
            // A retry of an attempt that left a live run finds that run instead of starting a second one.
            request_id: Some(request.to_owned()),
            permission_mode: mode,
            model,
            fast: None,
            effort,
            trust_vendor_home: None,
            unlisted: false,
            side_question_of: None,
            wire_prompt: None,
        },
        grant,
    )
}

/// Starts `bot`'s one-turn reply run in the team's folder, in the mode its tasks run in (decision 0122). No task is
/// linked: the room line that asked names the run.
#[expect(
    clippy::too_many_arguments,
    reason = "forwards room prompt, actor, and secret grant into shared room session helper"
)]
pub(super) fn start_reply_run(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    bot: &BotRow,
    prompt: String,
    request: &str,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<String, ErrorBody> {
    let run = RoomRun {
        kind: bot.kind.clone(),
        prompt,
        title: format!("{} replies in the Conference room", bot.name),
        request: request.to_owned(),
        read_only: false,
        permission_mode: team_mode(agents, team, bot),
    };
    let options = bot_options(
        agents,
        &bot.kind,
        bot.model.as_deref(),
        bot.effort.as_deref(),
    );
    start_room_session(
        store, agents, workspaces, team, run, options, grant, changes, true,
    )
}

/// A one-turn run of the Conference room in the team's folder: a bot's reply, or the routing query (AUTO-13).
pub(super) struct RoomRun {
    pub(super) kind: String,
    pub(super) prompt: String,
    pub(super) title: String,
    pub(super) request: String,
    pub(super) read_only: bool,
    pub(super) permission_mode: Option<String>,
}

/// Starts `run` in `team`'s folder and returns its session, with the default model and effort of its kind.
pub(super) fn start_room_run(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    run: RoomRun,
    grant: SecretGrant,
    changes: &mut Changes,
) -> Result<String, ErrorBody> {
    start_room_session(
        store,
        agents,
        workspaces,
        team,
        run,
        (None, None),
        grant,
        changes,
        true,
    )
}

/// Resolves the working folder for a room session, honoring any `@project:<name>` mention in `prompt`.
fn room_session_workspace(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    prompt: &str,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    let projects = store.list_team_projects(&team.id).map_err(store_error)?;
    if let Some(project_id) = super::swarm_dispatch::project_id_for_brief(prompt, &projects)
        && let Some(source) = store
            .get_team_project(&project_id)
            .map_err(store_error)?
            .and_then(|tp| tp.source_project_id)
        && let Some(project) =
            unless_missing(workspaces.show_project(&source), codes::PROJECT_NOT_FOUND)?
    {
        match project.kind {
            ProjectKind::Folder => {
                return linked_folder(workspaces, &project.id, &project.path, changes);
            }
            ProjectKind::Git => {
                if let Some(ws) = linked_git_read_only(workspaces, &project, changes)? {
                    return Ok(ws);
                }
            }
            ProjectKind::Unknown => {}
        }
    }
    team_folder(store, workspaces, team, changes)
}

/// Starts `run` in `team`'s folder (or mentioned project workspace) with the model and effort the run names, and returns its session.
#[expect(
    clippy::too_many_arguments,
    reason = "shared room session starter across store, runtime handles, room run, and deltas"
)]
fn start_room_session(
    store: &Store,
    agents: &Agents,
    workspaces: &Workspaces,
    team: &TeamRow,
    run: RoomRun,
    options: (Option<String>, Option<String>),
    grant: SecretGrant,
    changes: &mut Changes,
    prefer_chat: bool,
) -> Result<String, ErrorBody> {
    // The team folder or mentioned project workspace is resolved under the gate, as a task start does.
    let _gate = start_gate();
    let workspace = room_session_workspace(store, workspaces, team, &run.prompt, changes)?;
    let (model, effort) = options;
    let params = AgentStartParams {
        account: None,
        workspace: Some(workspace.id),
        kind: run.kind,
        prompt: Some(run.prompt),
        args: Vec::new(),
        env: BTreeMap::new(),
        read_only: run.read_only,
        title: Some(run.title),
        cols: None,
        rows: None,
        request_id: Some(run.request),
        permission_mode: run.permission_mode,
        model,
        fast: None,
        effort,
        trust_vendor_home: None,
        unlisted: false,
        side_question_of: None,
        wire_prompt: None,
    };
    if prefer_chat {
        start_agent_session(agents, params, grant)
    } else {
        Ok(agents.start(params, grant)?.id)
    }
}

/// The mode a team's bot runs in (decision 0072, amendment "team access"; decision 0083): a full-access team names the
/// first bypass mode its kind declares that a start can apply; a team with default access, or a kind with no such mode,
/// passes none, so the vendor CLI starts in its own default.
pub(super) fn team_mode(agents: &Agents, team: &TeamRow, bot: &BotRow) -> Option<String> {
    team_mode_for_kind(agents, team, &bot.kind)
}

fn team_mode_for_kind(agents: &Agents, team: &TeamRow, kind: &str) -> Option<String> {
    if team.access != ACCESS_FULL {
        return None;
    }
    let mode = agents.startable_bypass_mode(kind);
    if mode.is_none() {
        tracing::info!(
            kind = %kind,
            "a full-access team's bot runs in its agent's default mode: the kind has no bypass mode a start can apply"
        );
    }
    mode
}

/// Links the spawned session to the task. When that fails, the session is abandoned so no unlinked process survives.
fn settle(
    store: &Store,
    stop: impl FnOnce(&str) -> Result<(), ErrorBody>,
    row: &TaskRow,
    attempt: &str,
    session: &str,
    changes: &mut Changes,
) -> Result<(), ErrorBody> {
    let error = match store.link_task_session(&row.id, session, now_ms()) {
        Ok(true) => {
            changes.task = Some(row.id.clone());
            return Ok(());
        }
        Ok(false) => unlinked(store, &row.id),
        Err(error) => store_error(error),
    };
    Err(abandon(store, stop, row, attempt, session, error, changes)?)
}

/// Why a link wrote no row: the task is gone, was marked finished during the start, or another start linked it.
fn unlinked(store: &Store, id: &str) -> ErrorBody {
    match store.get_task(id) {
        Ok(None) => removed(),
        Ok(Some(current)) if current.session_id.is_none() && current.outcome.is_some() => {
            ErrorBody::new(
                codes::TASK_CHANGED,
                format!("task {id} was marked finished while it started"),
            )
        }
        Ok(Some(_)) | Err(_) => ErrorBody::new(
            codes::TASK_STARTED,
            format!("task {id} was started by another call"),
        ),
    }
}

/// Stops a session its task does not name and records `error`. The attempt is settled once the stop succeeded; a failed
/// stop keeps it, so a retry names the same run instead of starting a second one.
fn abandon(
    store: &Store,
    stop: impl FnOnce(&str) -> Result<(), ErrorBody>,
    row: &TaskRow,
    attempt: &str,
    session: &str,
    error: ErrorBody,
    changes: &mut Changes,
) -> Result<ErrorBody, ErrorBody> {
    let error = match stop(session) {
        Ok(()) => {
            store
                .end_task_start_attempt(&row.id, attempt)
                .map_err(store_error)?;
            error
        }
        Err(stop_error) => ErrorBody::new(
            &error.code,
            format!(
                "{}; its agent session {session} could not be stopped: {}",
                error.message, stop_error.message
            ),
        ),
    };
    record_failure(store, row, error, changes)
}

/// Records a failed start on the task when it still exists without a session, and gives the error back.
fn record_failure(
    store: &Store,
    row: &TaskRow,
    error: ErrorBody,
    changes: &mut Changes,
) -> Result<ErrorBody, ErrorBody> {
    // The failure that trips the breaker is recorded as such, with the reason it failed, as pv96 words it.
    let failures = store.task_start_failures(&row.id).map_err(store_error)?;
    let error = if failures + 1 >= CIRCUIT_BREAK_FAILURES {
        ErrorBody::new(
            codes::TASK_CIRCUIT_BROKEN,
            format!("Circuit broken: {}", error.message),
        )
    } else {
        error
    };
    if store
        .set_task_start_error(&row.id, &error.code, &error.message, now_ms())
        .map_err(store_error)?
    {
        changes.add_task(row.id.clone());
    }
    Ok(error)
}

/// The team's folder workspace: `<workspaces root>/bot-teams/<team id>`, in the "Bot teams" folder project, shared by
/// the team's bots (several writers). Made on the first start; made again if the workspace was removed.
fn team_folder(
    store: &Store,
    workspaces: &Workspaces,
    team: &TeamRow,
    changes: &mut Changes,
) -> Result<Workspace, ErrorBody> {
    if let Some(id) = store.team_workspace(&team.id).map_err(store_error)?
        && let Some(workspace) =
            unless_missing(workspaces.show_workspace(&id), codes::WORKSPACE_NOT_FOUND)?
    {
        // Idempotent; covers a start that stopped between making the workspace and sharing it.
        workspaces.share_writers(&workspace.id)?;
        return Ok(workspace);
    }
    let root = workspaces.default_root().join(TEAMS_FOLDER);
    let folder = root.join(&team.id);
    // Checked before the folder is made, so nothing is written inside a project that is not ours.
    let found = unless_missing(
        workspaces.show_project(&path_text(&root)?),
        codes::PROJECT_NOT_FOUND,
    )?;
    if let Some(project) = found
        .as_ref()
        .filter(|project| project.kind != ProjectKind::Folder)
    {
        return Err(ErrorBody::new(
            codes::TEAM_FOLDER_TAKEN,
            format!(
                "{} is already added as project {}, which is not a folder project; remove that project to run team tasks",
                root.display(),
                project.name
            ),
        ));
    }
    std::fs::create_dir_all(&folder).map_err(|error| {
        ErrorBody::new(
            codes::INTERNAL,
            format!(
                "cannot create the team folder {}: {error}",
                folder.display()
            ),
        )
    })?;
    let project = match found {
        Some(project) => project,
        None => {
            let project = workspaces.add_project(ProjectAddParams {
                icon: None,
                path: path_text(&root)?,
                name: Some(TEAMS_PROJECT_NAME.to_owned()),
                kind: Some(ProjectKind::Folder),
                workspaces_root: None,
            })?;
            changes.project = Some(project.id.clone());
            project
        }
    };
    let workspace = workspaces.create_workspace(WorkspaceCreateParams {
        startup_agent: None,
        in_place: false,
        project: project.id,
        name: team.id.clone(),
        branch: None,
        base: None,
        existing_branch: false,
        refresh_base: false,
        path: Some(path_text(&folder)?),
        request_id: Some(format!("team.folder:{}", team.id)),
        no_setup: false,
        unique_name: false,
        name_generated: false,
    })?;
    workspaces.share_writers(&workspace.id)?;
    store
        .set_team_workspace(&team.id, &workspace.id)
        .map_err(store_error)?;
    changes.workspace = Some(workspace.id.clone());
    Ok(workspace)
}

/// `None` for a lookup refused with `missing`; any other failure refuses the start.
fn unless_missing<T>(found: Result<T, DomainError>, missing: &str) -> Result<Option<T>, ErrorBody> {
    match found {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.code() == missing => Ok(None),
        Err(error) => Err(ErrorBody::from(error)),
    }
}

fn path_text(path: &Path) -> Result<String, ErrorBody> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        ErrorBody::new(
            codes::INTERNAL,
            format!(
                "the team folder path is not valid Unicode: {}",
                path.display()
            ),
        )
    })
}

/// The bot's first prompt: who it is, its team and job, the task, then the project's goal and brief when the task is in a
/// project (as pv96 gives them), and the branch when it works in its own worktree.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn prompt(
    team: &TeamRow,
    bot: &BotRow,
    task: &TaskRow,
    project: Option<&TeamProjectRow>,
    branch: Option<&str>,
) -> String {
    actor_prompt(
        team,
        TaskActor::Bot(bot),
        task,
        project,
        branch,
        None,
        false,
    )
}

fn actor_prompt(
    team: &TeamRow,
    actor: TaskActor<'_>,
    task: &TaskRow,
    project: Option<&TeamProjectRow>,
    branch: Option<&str>,
    workspace_path: Option<&str>,
    read_only: bool,
) -> String {
    let role_label = match actor {
        TaskActor::Bot(_) => "a bot",
        TaskActor::Worker(_) => "an ephemeral Swarm worker",
    };
    let mut text = format!(
        "You are {}, {role_label} in the team {}.\nYour job: {}\n",
        actor.name(),
        team.name,
        actor.job()
    );
    if read_only {
        text.push_str(
            "You are running in read-only mode. Do not modify files. \
             Inspect directly and return your concrete findings in your final answer without calling ExitPlanMode or waiting for plan approval unless the request explicitly asks for a plan.\n",
        );
    }
    text.push_str(
        "Respond in the exact same language as the user's request above or below (for example, Spanish if the request is in Spanish, English if in English).\n",
    );
    text.push_str(
        "Conference Room collaboration protocol: hand off or reply directly to peers via `@<peer-name>` (e.g. `massorca team room post`) without routing routine hops through `@Coordinator`; tag `@Coordinator [done] <summary>` on final deliverables or `@Coordinator [blocked] <blocker>` on blockers.\n",
    );
    if let Some(dir) = workspace_path {
        text.push_str(&format!("Working directory: {dir}\n"));
    }
    if !team.purpose.is_empty() {
        text.push_str(&format!("The team's purpose: {}\n", team.purpose));
    }
    text.push_str(&format!("\nTask: {}\n", task.title));
    if !task.body.is_empty() {
        text.push_str(&format!("\n{}\n", task.body));
    }
    if let Some(project) = project {
        let brief = project.brief.trim();
        let read = if brief.is_empty() {
            ""
        } else {
            " Read its brief before you start."
        };
        text.push_str(&format!(
            "\nThis task is part of the project \"{}\".{read}\n",
            project.name
        ));
        if !project.goal.trim().is_empty() {
            text.push_str(&format!("Goal: {}\n", project.goal.trim()));
        }
        if !brief.is_empty() {
            text.push_str(&format!("\nBrief:\n{brief}\n"));
        }
    }
    if let Some(branch) = branch {
        text.push_str(&format!(
            "\nYou work in your own git worktree on the branch {branch}. It was made from the project's base, without \
             the uncommitted changes of the main checkout. Commit your work on this branch; the owner merges it.\n"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use massorca_core_store::{
        AgentSessionRow, ProjectKind as StoredProjectKind, ProjectRow, TaskOrigin, TaskOutcome,
        WorkspaceKind, WorkspaceRow, WorkspaceState,
    };

    use super::*;

    fn declared_models() -> Vec<(String, Option<Vec<String>>)> {
        vec![
            ("opus".to_owned(), None),
            ("haiku".to_owned(), Some(vec!["low".to_owned()])),
        ]
    }

    fn declared_levels() -> Vec<String> {
        vec!["low".to_owned(), "high".to_owned()]
    }

    #[test]
    fn a_stored_model_and_level_the_kind_still_offers_are_sent() {
        assert_eq!(
            offered_options(
                &declared_models(),
                &declared_levels(),
                Some("opus"),
                Some("high")
            ),
            (Some("opus".to_owned()), Some("high".to_owned()))
        );
    }

    #[test]
    fn a_level_the_stored_model_does_not_accept_falls_back_to_none() {
        assert_eq!(
            offered_options(
                &declared_models(),
                &declared_levels(),
                Some("haiku"),
                Some("high")
            ),
            (Some("haiku".to_owned()), None)
        );
    }

    #[test]
    fn a_model_the_kind_no_longer_declares_falls_back_to_none_with_its_level() {
        assert_eq!(
            offered_options(
                &declared_models(),
                &declared_levels(),
                Some("gone"),
                Some("low")
            ),
            (None, None)
        );
    }

    #[test]
    fn a_level_the_kind_no_longer_declares_falls_back_to_none() {
        assert_eq!(
            offered_options(
                &declared_models(),
                &declared_levels(),
                Some("opus"),
                Some("max")
            ),
            (Some("opus".to_owned()), None)
        );
    }

    #[test]
    fn a_level_without_a_model_stands_when_the_kind_declares_it() {
        assert_eq!(
            offered_options(&declared_models(), &declared_levels(), None, Some("low")),
            (None, Some("low".to_owned()))
        );
    }

    fn task_in(store: &Store) -> TaskRow {
        let id = new_id();
        let team = TeamRow {
            name: id.clone(),
            id,
            purpose: String::new(),
            character: "triangle".to_owned(),
            access: "full".to_owned(),
            workspaces: false,
            created_at: 1,
        };
        store.insert_team(&team).expect("team");
        let task = TaskRow {
            id: new_id(),
            team_id: team.id,
            project_id: None,
            bot_id: None,
            title: "parse".to_owned(),
            body: String::new(),
            origin: TaskOrigin::Cli,
            session_id: None,
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: 1,
            updated_at: 1,
        };
        store.insert_task(&task).expect("task");
        task
    }

    fn attempt_of(store: &Store, task: &TaskRow) -> Option<String> {
        store
            .begin_task_start_attempt(&task.id, "probe")
            .expect("attempt")
            .filter(|attempt| attempt != "probe")
    }

    #[test]
    fn a_linked_session_is_kept_and_settles_the_attempt() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };

        settle(
            &store,
            stop,
            &task,
            &attempt,
            "session-1",
            &mut Changes::default(),
        )
        .expect("linked");

        let current = store.get_task(&task.id).expect("read").expect("task");
        assert_eq!(current.session_id.as_deref(), Some("session-1"));
        assert!(stopped.borrow().is_empty());
        assert_eq!(attempt_of(&store, &task), None);
    }

    #[test]
    fn a_session_that_loses_the_link_to_another_is_stopped() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        // Another session was linked first.
        assert!(store.link_task_session(&task.id, "other", 2).expect("link"));
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };

        let error = settle(
            &store,
            stop,
            &task,
            &attempt,
            "session-1",
            &mut Changes::default(),
        )
        .expect_err("not linked");

        assert_eq!(error.code, codes::TASK_STARTED);
        assert_eq!(*stopped.borrow(), vec!["session-1".to_owned()]);
        let kept = store.get_task(&task.id).expect("read").expect("task");
        assert_eq!(kept.session_id.as_deref(), Some("other"));
    }

    #[test]
    fn a_removed_task_stops_its_session_and_names_a_failed_stop() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        assert!(store.delete_task(&task.id).expect("delete"));
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };
        let error = settle(
            &store,
            stop,
            &task,
            &attempt,
            "session-1",
            &mut Changes::default(),
        )
        .expect_err("task gone");
        assert_eq!(error.code, codes::TASK_NOT_FOUND);
        assert_eq!(*stopped.borrow(), vec!["session-1".to_owned()]);

        // A stop that fails is named in the error.
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-2")
            .expect("attempt")
            .expect("task");
        assert!(store.delete_task(&task.id).expect("delete"));
        let failing = |_: &str| {
            Err(ErrorBody::new(
                codes::INTERNAL,
                "the terminal did not answer",
            ))
        };
        let error = settle(
            &store,
            failing,
            &task,
            &attempt,
            "session-2",
            &mut Changes::default(),
        )
        .expect_err("task gone");
        assert_eq!(error.code, codes::TASK_NOT_FOUND);
        assert!(error.message.contains("could not be stopped"));
    }

    /// An agent session row keyed by `request`, as a start that failed after its spawn point leaves it.
    fn spawned_session(store: &Store, request: &str) -> String {
        let project = ProjectRow {
            id: new_id(),
            kind: StoredProjectKind::Folder,
            path: format!("/work/{}", new_id()),
            path_key: new_id(),
            name: new_id(),
            workspaces_root: "/work/root".to_owned(),
            base_ref: None,
            icon: None,
            added_at: 1,
        };
        store.insert_project(&project).expect("project");
        let workspace = WorkspaceRow {
            in_place: false,
            id: new_id(),
            project_id: project.id,
            kind: WorkspaceKind::Folder,
            name: "main".to_owned(),
            path: "/work/team".to_owned(),
            path_key: new_id(),
            branch: None,
            base_ref: None,
            created_branch: false,
            state: WorkspaceState::Ready,
            request_id: None,
            created_at: 1,
            comment: None,
            name_generated: false,
        };
        store.insert_workspace(&workspace).expect("workspace");
        let session = AgentSessionRow {
            id: new_id(),
            kind: "fake".to_owned(),
            workspace_id: workspace.id,
            parent_id: None,
            title: None,
            read_only: false,
            agent_ref: None,
            terminal_id: Some("terminal-1".to_owned()),
            request_id: Some(request.to_owned()),
            created_at: 1,
            exit: None,
            activity: None,
            result: None,
            brought_back_at: None,
            holds_secrets: false,
            mode: massorca_core_store::RunMode::default(),
            pending_permission_mode: None,
            retained: false,
            released_at: None,
            unlisted: false,
            side_question_of: None,
        };
        store.insert_agent_session(&session).expect("session");
        session.id
    }

    #[test]
    fn a_task_marked_finished_during_its_start_stops_the_run_and_records_why() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        // `task.done` landed between the spawn and the link.
        assert!(
            store
                .set_task_outcome(&task.id, TaskOutcome::Success, None, 2)
                .expect("done")
        );
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };

        let error = settle(
            &store,
            stop,
            &task,
            &attempt,
            "session-1",
            &mut Changes::default(),
        )
        .expect_err("not linked");

        assert_eq!(error.code, codes::TASK_CHANGED);
        assert_eq!(*stopped.borrow(), vec!["session-1".to_owned()]);
        let kept = store.get_task(&task.id).expect("read").expect("task");
        assert_eq!(kept.session_id, None);
        assert_eq!(kept.error_code.as_deref(), Some(codes::TASK_CHANGED));
        assert_eq!(attempt_of(&store, &task), None);
    }

    #[test]
    fn a_start_that_failed_after_its_spawn_stops_the_session_it_left() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        let request = request_id(&task.id, &attempt);
        let session = spawned_session(&store, &request);
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };

        let error = after_failed_start(
            &store,
            stop,
            &task,
            &attempt,
            &request,
            ErrorBody::new(codes::INTERNAL, "the view failed"),
            &mut Changes::default(),
        )
        .expect("recorded");

        assert_eq!(error.code, codes::INTERNAL);
        assert_eq!(*stopped.borrow(), vec![session]);
        assert_eq!(attempt_of(&store, &task), None);
        let kept = store.get_task(&task.id).expect("read").expect("task");
        assert_eq!(kept.error_code.as_deref(), Some(codes::INTERNAL));
    }

    #[test]
    fn a_session_left_by_a_failed_start_keeps_its_attempt_until_a_stop_succeeds() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        let request = request_id(&task.id, &attempt);
        spawned_session(&store, &request);
        let failing = |_: &str| {
            Err(ErrorBody::new(
                codes::INTERNAL,
                "the terminal did not answer",
            ))
        };

        let error = after_failed_start(
            &store,
            failing,
            &task,
            &attempt,
            &request,
            ErrorBody::new(codes::INTERNAL, "the view failed"),
            &mut Changes::default(),
        )
        .expect("recorded");

        assert!(error.message.contains("could not be stopped"));
        // The attempt stays, so a retry names the same request and finds that run.
        assert_eq!(
            store.task_start_attempt(&task.id).expect("read").as_deref(),
            Some(attempt.as_str())
        );
    }

    #[test]
    fn a_start_that_failed_before_any_spawn_settles_its_attempt_and_stops_nothing() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let attempt = store
            .begin_task_start_attempt(&task.id, "attempt-1")
            .expect("attempt")
            .expect("task");
        let stopped = RefCell::new(Vec::new());
        let stop = |session: &str| {
            stopped.borrow_mut().push(session.to_owned());
            Ok(())
        };

        after_failed_start(
            &store,
            stop,
            &task,
            &attempt,
            &request_id(&task.id, &attempt),
            ErrorBody::new(codes::AGENT_NOT_INSTALLED, "no such program"),
            &mut Changes::default(),
        )
        .expect("recorded");

        assert!(stopped.borrow().is_empty());
        assert_eq!(attempt_of(&store, &task), None);
    }

    #[test]
    fn a_task_worktree_is_named_after_its_title_and_attempt() {
        assert_eq!(
            worktree_name("Parse the Headers!", "AbC123xyz"),
            "parse-the-headers-abc123"
        );
        assert_eq!(
            worktree_name("Añadir créditos", "a1b2c3d4"),
            "anadir-creditos-a1b2c3"
        );
        assert_eq!(worktree_name("¿?", "a1b2c3d4"), "child-a1b2c3");
        let long = worktree_name(&"word ".repeat(20), "a1b2c3d4");
        let slug = long.strip_suffix("-a1b2c3").expect("suffix");
        assert!(slug.len() <= WORKTREE_SLUG_MAX_CHARS, "{long}");
        assert!(!slug.ends_with('-'), "{long}");
    }

    #[test]
    fn a_task_in_its_own_worktree_is_told_its_branch_and_what_it_does_not_carry() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let team = store.get_team(&task.team_id).expect("read").expect("team");
        let bot = BotRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "mara".to_owned(),
            job: "Writes the parser".to_owned(),
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };

        let own = prompt(&team, &bot, &task, None, Some("parse-a1b2c3"));
        assert!(own.contains("branch parse-a1b2c3"), "{own}");
        assert!(
            own.contains("uncommitted changes of the main checkout"),
            "{own}"
        );
        assert!(!prompt(&team, &bot, &task, None, None).contains("worktree"));
    }

    #[test]
    fn a_task_in_a_project_reads_the_projects_goal_and_brief() {
        let store = Store::open_in_memory().expect("store");
        let task = task_in(&store);
        let team = store.get_team(&task.team_id).expect("read").expect("team");
        let bot = BotRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "mara".to_owned(),
            job: "Writes the parser".to_owned(),
            kind: "fake".to_owned(),
            model: None,
            effort: None,
            lead: false,
            created_at: 1,
        };
        let mut project = TeamProjectRow {
            id: new_id(),
            team_id: team.id.clone(),
            name: "Parser".to_owned(),
            goal: "Parse every header".to_owned(),
            brief: "Keep the public API.".to_owned(),
            created_at: 1,
            source_project_id: None,
            code_source: None,
            archived_at: None,
        };

        let text = prompt(&team, &bot, &task, Some(&project), None);
        assert!(
            text.contains(
                "This task is part of the project \"Parser\". Read its brief before you start.\nGoal: Parse every header\n\nBrief:\nKeep the public API.\n"
            ),
            "{text}"
        );

        // A project without a goal or brief only names itself.
        project.goal = String::new();
        project.brief = "  ".to_owned();
        let bare = prompt(&team, &bot, &task, Some(&project), None);
        assert!(
            bare.ends_with("This task is part of the project \"Parser\".\n"),
            "{bare}"
        );
        assert!(!prompt(&team, &bot, &task, None, None).contains("project \""));
    }
}

#[cfg(test)]
pub(super) mod run_scope_tests {
    use std::path::Path;
    use std::sync::Arc;

    use massorca_core_agents::{
        AgentsConfig, BuiltInPackages, KindSettingsStore, RunIdentity, SearchEnv, VendorSearch,
    };
    use massorca_core_git::Git;
    use massorca_core_store::{TaskOrigin, TeamProjectRow};
    use massorca_core_terminal::{
        ManagerConfig, TerminalBackend, TerminalManager, shell::EnvSnapshot,
    };

    use super::*;

    pub(in crate::features::teams) fn git(dir: &Path, args: &[&str]) -> String {
        let out = massorca_process::command("git")
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A git repository with one commit on `main`.
    pub(in crate::features::teams) fn repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README.md"), "app\n").unwrap();
        git(dir, &["add", "README.md"]);
        git(dir, &["commit", "-q", "-m", "first"]);
    }

    fn task(
        store: &Store,
        team: &str,
        project: Option<&str>,
        bot: Option<&str>,
        session: Option<&str>,
    ) -> TaskRow {
        let row = TaskRow {
            id: new_id(),
            team_id: team.to_owned(),
            project_id: project.map(str::to_owned),
            bot_id: bot.map(str::to_owned),
            title: "fix the parser".to_owned(),
            body: String::new(),
            origin: TaskOrigin::Cli,
            session_id: session.map(str::to_owned),
            outcome: None,
            error: None,
            error_code: None,
            workspace_id: None,
            branch: None,
            created_at: now_ms(),
            updated_at: now_ms(),
        };
        store.insert_task(&row).unwrap();
        row
    }

    fn run(session: &str, workspace: &str, project: &str) -> Principal {
        Principal::Run(Arc::new(RunIdentity {
            session: session.to_owned(),
            workspace: workspace.to_owned(),
            project: project.to_owned(),
            workspace_only: false,
        }))
    }

    /// A team `a` whose project `linked` takes its code from git project `app`, a bot, and a coordinator task whose
    /// session is `coordinator`. Returns the store, the domain, the agents, the app project id and the repo path.
    fn host(root: &Path) -> (Store, Workspaces, Agents, String, std::path::PathBuf) {
        let store = Store::open_in_memory().unwrap();
        let workspaces = Workspaces::new(
            store.clone(),
            Git::with_binary("git"),
            root.join("workspaces"),
        );
        let app_dir = root.join("app");
        repo(&app_dir);
        let app = workspaces
            .add_project(ProjectAddParams {
                icon: None,
                path: app_dir.to_string_lossy().into_owned(),
                name: Some("app".to_owned()),
                kind: Some(ProjectKind::Git),
                workspaces_root: None,
            })
            .unwrap();
        store
            .insert_team(&TeamRow {
                id: "a".to_owned(),
                name: "a".to_owned(),
                purpose: String::new(),
                character: String::new(),
                access: "default".to_owned(),
                workspaces: true,
                created_at: now_ms(),
            })
            .unwrap();
        store
            .insert_team_project(&TeamProjectRow {
                id: "linked".to_owned(),
                team_id: "a".to_owned(),
                name: "app".to_owned(),
                goal: String::new(),
                brief: String::new(),
                created_at: now_ms(),
                source_project_id: Some(app.id.clone()),
                code_source: None,
                archived_at: None,
            })
            .unwrap();
        store
            .insert_bot(&BotRow {
                id: "bot".to_owned(),
                team_id: "a".to_owned(),
                name: "Mara".to_owned(),
                job: "writes code".to_owned(),
                kind: "not-installed".to_owned(),
                model: None,
                effort: None,
                lead: false,
                created_at: now_ms(),
            })
            .unwrap();
        task(&store, "a", None, Some("bot"), Some("coordinator"));
        let agents = agents_over(&store, root);
        (store, workspaces, agents, app.id, app_dir)
    }

    /// The agents domain over `store`, with its folders under `root`.
    pub(in crate::features::teams) fn agents_over(store: &Store, root: &Path) -> Agents {
        Agents::new(AgentsConfig {
            store: store.clone(),
            terminals: TerminalBackend::Embedded(TerminalManager::new(ManagerConfig::new(
                EnvSnapshot::current(),
                "test",
            ))),
            workspaces: Arc::new(Workspaces::new(
                store.clone(),
                Git::with_binary("git"),
                root.join("workspaces"),
            )),
            profile_dir: root.join("profile"),
            massorca_bin: std::path::PathBuf::from("massorca"),
            conversations_default: root.join("conversations"),
            env_provider: None,
            kind_packages: Arc::new(BuiltInPackages),
            vendor_env: None,
            vendor_search: VendorSearch::fixed(SearchEnv::current()),
            kind_settings: Some(KindSettingsStore::in_memory()),
        })
    }

    /// A run of the same team, outside the project the task is linked to, is refused `task.start` before anything is
    /// made: no workspace in the store and no branch in the repository. A run inside that project starts it.
    #[test]
    fn a_run_starts_a_task_only_where_the_task_runs_in_its_scope() {
        let root = tempfile::tempdir().unwrap();
        let (store, workspaces, agents, app, app_dir) = host(root.path());
        let linked = task(&store, "a", Some("linked"), Some("bot"), None);
        let branches = || git(&app_dir, &["branch", "--format=%(refname:short)"]);
        let before = branches();
        let workspaces_before = workspaces.list_workspaces(Some(&app)).unwrap().len();

        let outside = run("coordinator", "elsewhere", "other-project");
        let mut changes = Changes::default();
        let refused = start_checked(
            &store,
            &agents,
            &workspaces,
            &outside,
            &linked.id,
            SecretGrant::Withhold("test"),
            &mut changes,
        )
        .unwrap_err();
        assert_eq!(
            refused.code,
            codes::PERMISSION_RUN_SCOPE,
            "{}",
            refused.message
        );
        assert_eq!(
            workspaces.list_workspaces(Some(&app)).unwrap().len(),
            workspaces_before,
            "no workspace is made for a refused start"
        );
        assert_eq!(branches(), before, "no branch is made for a refused start");

        // Inside the linked project, the start goes on and makes the task's worktree.
        let inside = run("coordinator", "app-main", &app);
        let started = start_checked(
            &store,
            &agents,
            &workspaces,
            &inside,
            &linked.id,
            SecretGrant::Withhold("test"),
            &mut changes,
        );
        if let Err(error) = &started {
            assert_ne!(error.code, codes::PERMISSION_RUN_SCOPE, "{}", error.message);
        }
        assert_eq!(
            workspaces.list_workspaces(Some(&app)).unwrap().len(),
            workspaces_before + 1
        );
    }

    #[test]
    fn prepare_read_only_registers_in_place_git_workspace_and_prompt_includes_dir() {
        let root = tempfile::tempdir().unwrap();
        let (store, workspaces, _agents, app, app_dir) = host(root.path());
        assert!(
            workspaces
                .list_workspaces(Some(&app))
                .unwrap()
                .iter()
                .all(|w| !w.in_place),
            "host fixture starts without an in-place workspace"
        );
        let team = store.get_team("a").unwrap().unwrap();
        let linked_task = task(&store, "a", Some("linked"), Some("bot"), None);
        let mut changes = Changes::default();
        let place = prepare_read_only(&store, &workspaces, &team, &linked_task, &mut changes)
            .expect("prepare_read_only registers in-place checkout");
        assert!(!place.own_worktree);
        assert!(place.workspace.in_place);
        assert_eq!(place.workspace.project_id, app);
        assert_eq!(
            std::fs::canonicalize(&place.workspace.path).unwrap(),
            std::fs::canonicalize(&app_dir).unwrap()
        );
        assert!(changes.workspace.is_some());

        let bot = store.get_bot("bot").unwrap().unwrap();
        let ro_prompt = actor_prompt(
            &team,
            TaskActor::Bot(&bot),
            &linked_task,
            None,
            None,
            Some(&place.workspace.path),
            true,
        );
        assert!(ro_prompt.contains("Working directory:"));
        assert!(ro_prompt.contains("ExitPlanMode"));
        assert!(ro_prompt.contains("Respond in the exact same language"));
        assert!(ro_prompt.contains("@<peer-name>"));
        assert!(ro_prompt.contains("@Coordinator [done]"));
        assert!(ro_prompt.contains("@Coordinator [blocked]"));
    }

    #[test]
    fn room_session_workspace_resolves_project_mention_dir() {
        let root = tempfile::tempdir().unwrap();
        let (store, workspaces, _agents, _app, app_dir) = host(root.path());
        let team = store.get_team("a").unwrap().unwrap();
        let mut changes = Changes::default();
        let ws = room_session_workspace(
            &store,
            &workspaces,
            &team,
            "Revisa @project:app por favor",
            &mut changes,
        )
        .expect("room_session_workspace resolves @project:linked");
        assert_eq!(
            std::fs::canonicalize(&ws.path).unwrap(),
            std::fs::canonicalize(&app_dir).unwrap()
        );
    }
}
