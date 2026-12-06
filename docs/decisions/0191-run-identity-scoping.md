# 0191: Agent run identity, scoped to the run's project

Status: accepted, 2026-11-30. A `massorca` command run inside an agent run tells the service which run it is, and the
service keeps what that run creates inside the run's own project.

## Context

Every connection on the local pipe acts as the owner (decision 0002): `handshake.rs` gives `Origin::Local` the
`Owner` principal, and `hello.auth` is optional. An agent run reaches the same pipe through the `massorca` on its
`PATH` (decision 0161). So an agent could start sessions, create workspaces and terminals, or run automations in any
project, and its children received the vault like any start by the owner. Only `team.delegate` checked that the caller
is a live run (decision 0128).

The owner's rule, relayed verbatim:

> "agent.start (and delegate) called from inside an agent run must carry the caller's run identity and be scoped: a run
> may start sessions only in its own workspace or project unless the owner's own client asks. Paired devices and the
> owner's CLI keep full access (owner rule: no per-device tiers); this is about a run's identity, not device scopes.
> ... old peers still work."

The owner chose option A:

> "build A, scoping as a policy for cooperating runs, and write 0191 exactly as honestly as you put it: it stops an
> agent acting by mistake or under prompt instruction, not a process that strips its environment; a real boundary needs
> an OS sandbox."

> "Scope is the run's project, not only its workspace: a coordinator must still create worktrees and sibling
> workspaces and delegate children inside its own project (orchestration, Teams, the owner's "drive other agents from
> one agent"). Outside the project is refused for a Run principal. Check every existing flow that a run legitimately
> uses (Teams delegation, automations, orchestration runs) still works; list them in the PR with a test each."

> "Children of a run get no vault grant unless the owner's client asked; a delegate with an omitted token is refused
> when the connection is a run."

> "Old CLIs and the owner's clients keep owner access; paired devices keep full access (owner rule: no per-device
> tiers). Capability agent-run-identity/1, per-feature layout."

> "The refusal message tells the agent what it may do instead, so it does not retry blindly."

Option B, a run as another OS user or in a sandbox, is not built. It is an owner decision in
`docs/design/pending-owner-review.md`.

## Decision

- D1 Identity on the wire. A run's `massorca` sends `hello.auth` = `{"method": "agent_run", "session": ..., "token":
  ...}` (`RunAuth`) from `MASSORCA_AGENT_SESSION` and `MASSORCA_AGENT_TOKEN`. It sends it only to the service that
  started the run, by the rule CLI-12 applies to `MASSORCA_TERMINAL_ID` (decision [0190](0190-orchestration-runs.md)):
  a local connection, no `--host`, the profile the run's terminal exported in `MASSORCA_PROFILE`, and its
  `MASSORCA_HOME` when set. Every local connection of the CLI goes through that one rule, reconnects included.
- D2 Principal. The service checks the token against its live runs in constant time. A match makes the connection
  `Principal::Run` with the run's session, workspace and that workspace's project. A token that matches no live run of
  the session fails the handshake with `auth.run_token_invalid`; it is never downgraded to the owner. No run auth means
  the owner, as before, so older CLIs, the desktop and the owner's CLI keep owner access. Network connections are
  unchanged: paired devices keep the access they have.
- D3 Permissions, amended 2026-11-30. A run holds every permission class, as the owner does; there are no per-device
  or per-run tiers. Two limits apply to a run only. First, it never does what acts on the whole host: the vault's
  `secret.set`, `link`, `unlink`, `remove`, `decline` and `reset_key`, every pairing and device operation, settings,
  extensions, agent accounts and credentials, project add and script trust, self-update, port forwards and
  `service.shutdown`. It keeps `secret.request`, which decision [0071](0071-secret-vault.md) binds to the run's own
  token and quota, so an agent can still ask the owner for a secret, and the read-only `secret.status`, `secret.list`
  and `secret.requests`, which never carry a value. `secret.requests` shows a run only its own requests: an entry
  names the secret's scope and name, the asking session and its reason, which would tell one agent what another asks
  for. Second, removal and stop operations (`workspace.remove`, `agent.stop`, `task.stop`, `automation.rm` and the
  like) act only inside its scope.
- D4 Scope. A run's scope is its project, or only its own workspace when that project is a container shared by
  unrelated work: the hidden conversations project (decision 0094) and the Bot teams folder project that holds every
  team's folder (decision 0072). A project's git worktrees and its plain folder workspaces are all in its scope.
  Outside it, the service refuses with `permission.run_scope`. Three layers enforce it, so a new entry point cannot
  forget it:
  - The agents core. A run's connection gets a scoped `Agents` handle (`for_caller`); `start_session_as`, which every
    start, chat start, delegation, fork, task start, routine run and room delivery passes, and `resume_at` check the
    workspace before anything is made. A start with no workspace makes a new conversation, which is outside every
    scope.
  - The run guard in dispatch. Every request of a run is checked by every place its params name (`session`,
    `parent`, `child`, `task`, `terminal`, `workspace`, `workspace_id` or `project`), not only the first. A scoped
    method whose request names no place, or a place that does not resolve, fails closed; so does an extension's
    method that names none. A read (`read` permission) that names no place passes, so a run's lists keep working;
    a read that names one is scoped like any other request. Every core method, reads included, is classified, and a
    lib test fails on one that is not. It refuses the host-wide methods of D3. It lets a run
    write into a terminal (`terminal.input`, `terminal.attach`) only when an agent run started that terminal, never the
    owner's own shell. A lib test lists every core method at `workspace` permission or above and fails when one is
    neither scoped, refused nor open with a stated reason.
  - Handlers, where the place is read from a record or work starts later with the owner's handle: automations by
    their project; `task.start` by the task's place alone, before its worktree or the team's folder is made: its
    linked project must be the run's project, or else its team folder the run's own workspace; `task.stop` by the
    workspace the task's session runs in, or by the task's place when it has no session, so a link repointed after
    the start does not move the check; `task.done`, `reopen`, `rm` and `update` by the task's place, or by team
    membership when the run is itself the session of a task of the same team (a coordinator bot managing its board,
    tasks that never started included); routines (`add`, `update`, `resume`, `run`), a person's line in
    `team.room_post`, `team.bot_add`, `team.bot_rm` and `team.bot_update` (its name included, since the room starts a
    bot by name, so swapping two bots' names would start one in place of the other), which the router, the timer or
    a later start acts on, by every place the team uses; a `team.update` that changes the name, by the same places,
    while `team.create` is refused for a run (G-i); `team.project_add` and `team.project_update` by where
    the project runs (its linked Workspaces project, else the team folder), before and after the change; membership
    alone never passes any of these; `team.delegate` stays in the
    run's own team and session, since a child filed in another team runs in that team's folder, and a writing child's
    place is checked by the same place rule before the child is stored or its worktree made; orchestration binds only
    a terminal in scope.
  - The run guard reads a Board task that never started where its team runs it (its linked project, else its team
    folder), and the `project` of `task.list`, `team.board` and `team.project_show` as a project of the team the request
    names, resolved the same way. The handlers and the guard share that one rule.
- D5 Message. The refusal names the method, the project asked for, the run's own workspace and project, and the way
  out: use the run's workspace or another of its project, or ask the owner to do it from their own client. `data`
  carries `session`, `workspace`, `project`, `workspace_only` and `requested_project`.
- D6 Vault and modes. A session started over a run's connection gets no vault grant, though the run holds
  host-admin: `SecretGrant::Withhold` for every start, resume, fork, delegation, chat start, task start or routine made
  by a Run principal. A run never asks for a bypass permission mode (decision 0083, R1, as delegation already refuses
  it): not on `agent.start`, `resume`, `fork`, `set_mode`, `agent.chat.start` or a startup agent, and never
  `team.create` or `team.update` with full access. Nor around `permission_mode`: a run passes no launch arguments of
  its own at all (`AgentStartParams.args`, what follows `--`), since any of them could pick a model, an effort or a
  mode. It chooses those through the typed `--model`, `--effort` and `--permission-mode` (`permission_mode`), which
  are checked; the refusal (`request.invalid_params`) says so. The owner's arguments are unchanged. A mode the service
  derives from the owner's own settings, such as a full-access team the owner made, is not the run's request and
  stays. A run's own
  `agent.start` env (`--env`) is an allowlist (G-h, amended 2026-11-30): a run sets only the names the started kind
  lists in its declaration's optional `run_env`, compared without case. Absent, as in every built-in kind, means a run
  sets none. Any other name is refused (`request.invalid_params`); the message names the allowed names, or says the kind
  allows none, and says to ask the owner. The G-b denylist stays as a floor inside the allowlist, in two steps. When the
  catalog loads, a kind is invalid when its `run_env` lists a name the fixed floor refuses or a variable that kind
  itself names; it cannot see the other kinds' names then. At each start, the floor is checked again against the names
  every declared kind gives, so no kind can let a run set another kind's home. The floor is every
  name the vault refuses (decision 0071, 0174 A5: `PATH`, `HOME`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, temp
  folders, loaders, trust stores, proxies, every `*_BASE_URL`), the `MASSORCA_` and `XDG_` prefixes; the `_KEY`,
  `_KEY_ID`, `_TOKEN`, `_TOKEN_FILE`, `_SECRET`, `_PASSWORD`, `_CREDENTIALS`, `_PROFILE`, `HOME`, `_CONFIG_DIR`,
  `_CONFIG_FILE`, `_BASE_URL`, `_API_URL`, `_ENDPOINT`, `_HOST` and `_PROXY` suffixes; `KUBECONFIG`, `DOCKER_CONFIG`,
  `ZDOTDIR` and `CLOUDSDK_CONFIG`; and every variable a declared kind names (its credential home, the vendor override
  of each credential source, its account and profile strip lists, its transcript folder variable and its inherited
  session markers). The owner's env is unchanged.
- D7 Delegate token. `agent.delegate` over a run's connection must carry the parent run's token
  (`agent.delegate_token_required` otherwise); core-agents then checks that it is the parent's (decision
  [0170](0170-delegated-children-report-back.md), 0055). The owner's client may still omit it.
- D8 Capability `agent-run-identity/1`, registered with the agent methods. A client needs nothing from it; it tells a
  client that this service scopes runs. An older service ignores a local `hello.auth`, so a new CLI keeps working
  against it as the owner.

## What this does not do

This is a policy for cooperating runs. It stops an agent acting by mistake or under prompt instruction, not a process
that strips its environment. A process in the run that unsets `MASSORCA_AGENT_SESSION` or `MASSORCA_AGENT_TOKEN`, or
`MASSORCA_PROFILE`, connects as the owner, because the pipe accepts any process of the same OS user and there is no
owner credential. The same process can read the profile's files and, by dropping its token, start runs that receive
the vault. A real boundary needs an OS sandbox or another OS user for runs (option B); see Known gaps.

Gaps, fixed and open. Every gap still open is listed once, with its risk and proposed fix, in Known gaps at the end:

- G1 Chat runs (open, see Known gaps).
- G2 `whoami` (open, see Known gaps).
- G3 Shell terminals a run made (open, see Known gaps).
- G4 Records with no workspace (open, see Known gaps).
- G-a (fixed, 2026-11-30) The run guard failed open on a missing or unresolved place and read only the first place
  key, so a raw client could name its own session on another method. It now fails closed and checks every key.
- G-e Another team's tasks in the run's project (accepted for now, see Known gaps).
- G-f (fixed, 2026-11-30) A bot could stop a teammate's run outside its scope through team membership. `task.stop`
  now checks the workspace the task's session runs in, else the task's place, never membership (D4); `task.done`,
  `reopen`, `rm` and `update` keep team membership.
- G-g (fixed, 2026-11-30) `task.show` on a task that never started, and `task.list --project`, were refused for a
  run. The guard now reads an unstarted task where its team runs it, and the `project` of `task.list`, `team.board`
  and `team.project_show` as the named team's project (D4). Both stay scoped: another team's task or project, or one
  linked to a project outside the run's scope, is refused.
- G-d (fixed, 2026-12-01) What a run's lists show. With no place named, these reads return the same as for the owner:
  `agent.list` every session of every project, `workspace.list` every workspace with the unregistered worktrees,
  `project.list` every listed project, `task.list` the tasks of the team named, any team, `team.board` and
  `team.project_list` without `--project` the Board and projects of the team named with `--team`, any team,
  `team.show` any team,
  `secret.status` the vault's protection, state and count, and `secret.list` the names (never values) in the scope
  named, any scope. `secret.requests` alone is narrowed: a run sees its own requests, never a value. Part 1 (fixed): a run's
  `agent.list` and `agent.watch` (sessions), `workspace.list` (with its unregistered worktrees) and `project.list` keep
  only what its scope permits, by `RunIdentity::permits`, the guard's own predicate. In a project, that is the project's
  sessions, workspaces, unregistered worktrees and the project itself. In a conversation or team folder, it is its own
  workspace's sessions and workspace, and no project or unregistered worktree: the guard refuses that run every
  project read, so the list does not show what it cannot open. The owner and devices are unchanged. `agent.tree` (fixed): a run whose tree is rooted outside its scope is refused with
  `permission.run_scope`, rather than shown a root it may not see or a cut-down tree (fail closed). Its children outside
  its scope are omitted. An in-scope child's `parent_id` can name an out-of-scope parent's opaque id; the run learns that
  id and nothing else of the parent. Part 2 (fixed): the
  Teams lists and the remaining list reads filter for a run by the same predicate, through the place the run guard
  reads for each record (`board_place`). A task's place is the workspace its session runs in once started, else its
  team's folder or the project its team project links; a team project's place is that linked project, else the folder.
  A workspace the store no longer has is in no scope, a workspace-only run's own id included (fail closed).
  `task.list` and `team.board` (any `--team`, with or without `--project`) keep the tasks whose place is in scope, and
  `team.project_list` the team projects whose place is, as `task.show` and `team.project_show` are guarded. A run that
  is itself the session of a task of team T may read T's tasks, Board and team projects, its own team only, so reads
  match what it may already change (a run that can change a task must be able to list and show it). That covers
  `task.list`, `task.show`, `team.board`, `team.project_list` and `team.project_show` for team T, in the handlers and in
  the run guard, by the Board write rule's own membership lookup (`run_own_team`, the session's task's team, counted
  only while that task has no outcome: a finished task grants no membership, for reads or writes). It grants
  no file or terminal access to the linked project: Board rows only, with no paths beyond what a task row already
  carries. On a task such a run sees `id`, `team_id`, `project_id`, `bot_id`, `title`, `body`, `origin`, `session_id`,
  `outcome`, `error`, `error_code`, `workspace_id`, `branch`, `column`, `state`, `last_known`, `created_at_ms` and
  `updated_at_ms` (a Board card carries the same subset with its bot's name); on a team project, `id`, `team_id`,
  `name`, `goal`, `brief`, `created_at_ms`, `code_source` (the team project's own) and `source_project` (the linked
  project's id), while `source_project_name` and `source_kind` describe the linked project and are left empty when that
  project is outside the run's scope (`team.project_show`, `team.project_list` and the view `team.project_rm`
  returns). A resumed session keeps its task's outcome (`agent.resume` clears the session's exit, not the task's
  outcome; only `task.reopen` clears it, and unlinks the session), so the run of a finished task stays outside its
  team's Board after a resume: intended, since a finished task's run does not manage the Board.
  `team.list` keeps a team with *any* place in scope (its folder or a linked project), not every place: a bot in its
  team's folder must see its own team even when the team also links a project it may not touch, and a run of a linked
  project sees the team that works there. A team with no folder and no link has no place and is in no scope.
  `team.show` refuses a run a team with no place in its scope with `permission.run_scope` (fail closed); a team's view
  lists no bots, projects or tasks, so there is nothing to trim. The reads of a team's own content name only a team,
  which is no place key, so the guard passes them; they hold the team's conversation and plans, so each handler refuses
  them the same way as `team.show` (fail closed): `team.bot_list`, `team.memory_list`, `team.room_list`,
  `team.room_mentions`, `team.room_resolve`, `team.routine_list`, `team.routine_runs` and `team.delegation_list`.
  `team.delegation_tree` names a `task`, which the guard scopes. In both delegation reads each delegated child is
  kept only when the run may read it, by the predicate `task.list` uses (its own team's, or its place in scope), since
  the owner may delegate from one team's task into another team's: a run never reads another team's child title,
  state or report through its own team's parent. `terminal.list` keeps a run's terminals by their
  workspace and its project. `automation.list` keeps the automations of the run's project, as the automation writes
  are checked, so a workspace-only run sees none, and its `orphan_count` counts only those; `automation.show` and
  `automation.runs`, which name an automation, not a place, refuse one outside the run's project with
  `permission.run_scope`. Each handler reads the caller from the request's own handle (the agents handle for Bot Teams,
  the request's principal elsewhere), through one function its tests drive. There is no team watch: Teams changes reach
  a run as `events.subscribe` ids only, and reading one goes through the reads above. The other reads of the run
  guard's `READS` list that name no place are safe for these reasons, and stay as they are: `orchestration.run_list`,
  `run_show`, `run_current`, `request_show` and `task_list` return Runs, records with no workspace (G4); `usage.list`
  and `usage.refresh`, `secret.list` and `secret.status` (names, never values), `agent.accounts.*`, `agent.kinds`,
  `skills.*`, `extensions.*`, `config.*`, `commands.describe`, `service.*`, `network.status`,
  `marketplace.service.status` and `hosted_review.provider_status` and `rate_limit` are host-wide state with no
  workspace or project.
- G-d2 Host reads that show a run every scope (open, see Known gaps).
- G-d3 First-match Board membership (open, see Known gaps).
- G-d4 No live run read of the Teams reads (open, see Known gaps).
- G-b (fixed, 2026-11-30) `agent.start --env` names were not checked for a run. The rule is in D6: no home,
  credential, vendor endpoint, config or `MASSORCA_*` name, derived from the vault's refused names, a fixed set of
  prefixes, suffixes and names, and every variable the declared kinds name. It is deliberately broad: a run asks the
  owner for anything else. `terminal.create --env` stays unchecked (Known gaps, G3).
- G-h (fixed, 2026-11-30) The refused env names of G-b grew one review finding at a time, which is the shape of a
  denylist: the next credential or config variable nobody listed passes. A run's `--env` is now an allowlist, the
  kind's `run_env` (D6), with the G-b denylist kept as a floor that the catalog and the start both apply. What the
  floor still leaves is in Known gaps.
- G-i (fixed, 2026-11-30) `team.update` checked only the `access` field and `team.create` was open, so a run could
  rename any team and create one under the old name; an owner's `@team:Name` line then filed its Todo task in the
  run's team, where the run read it. `team.create` is now refused for a run (`permission.run_scope`, the D5 shape),
  and a change to what the room router reads or where work runs (the name, the purpose, the workspaces flag) needs
  every place the team uses in the run's scope (`require_team_in_scope`), as a bot's rename does; the router puts every
  team's purpose in its routing prompt. Since the router matches team names without case, a create or a rename whose
  name differs from another team's only in case is refused with `team.name_in_use`, for the owner too. Full access
  stays the owner's choice. No existing flow has a run make teams: the run instructions, `docs/cli.md`, room routing
  and delegation all leave team creation to the owner. What remains open is in Known gaps.
- G-c (fixed, 2026-11-30) `team.bot_add`, `team.bot_rm`, `team.bot_update`, `team.project_add` and
  `team.project_update` were open to a run, so a run could add a bot of its choosing to any team, or repoint its team
  project's `source_project` to another project and then `team.delegate`, which made the child's worktree there
  before the core refused the spawn. These methods are now checked by their handlers where the change takes effect
  (D4), and `team.delegate` checks a writing child's place before the child is stored or anything is made.
- G-j (fixed, 2026-11-30) `team.delegate` from a bot run into another team was refused without the D5 way out or
  `data`. The refusal now has both: leave out `team`, post in the other team's room, or ask the owner to delegate it
  from their own client; `requested_project` is the project the other team's folder lives in. The live test
  `teams::a_bot_run_is_refused_into_another_team` runs unignored.
- G-k Names inside a run's own scope (open, see Known gaps). A run removes a team project only where it runs in the
  run's scope (its linked project, else its team's folder), as `team.project_update` (D3: removal acts only inside
  the run's scope; the coordinator's decision, listed for the owner).

### Entities the owner addresses by name

A name is how the owner points at something from a room line, a mention or the composer. A run never makes a name
point at something outside its scope.

| Entity | How the owner addresses it | Run can create | Run can rename | Rule now |
|---|---|---|---|---|
| Team | `@team:Name` in a room line, matched without case; `--team NAME` (id, then exact name) | No | Only a team whose every place is in its scope | `team.create` refused; the router-visible fields (name, purpose) and `workspaces` check `require_team_in_scope`; a name the router reads as another team's (`team_route_key`: ignoring ASCII case and the quotes, dots and stars it trims) is refused, owner included (G-i) |
| Bot | `@Name` in a room line; `--bot NAME` within its team | Only in a team in its scope | Only in a team in its scope | `team.bot_add`, `team.bot_update` by every place the team uses (G-c) |
| Team project | `@project:Name` in a room line; `--project NAME` within its team | Only where it runs in its scope | Only where it runs in its scope, before and after | `team.project_add`, `team.project_update` and `team.project_rm` by where it runs (G-c, D3) |
| File | `@file:path` inside a team project's folder | Not a record | Not a record | Resolved inside its project's folder; leaving it is `team.room_file_outside` |
| Routine | `team routine ... NAME` within its team (id, then the first exact name) | Only in a team in its scope | Only in a team in its scope | `team.routine_add`, `team.routine_update` by every place the team uses; `team.routine_rm` is open and starts nothing |
| Project | `--project NAME` (id, name or path; names are unique) | No (`project.add` is host-wide) | Only its own project | `project.update` is scoped by its project |
| Workspace | `--workspace NAME` (id, name or path; a name used in two projects is `selector.ambiguous`) | Only in its project | Only in its project | `workspace.create`, `workspace.rename` scoped; a same name elsewhere is refused, never picked |
| Automation | `automation ... NAME` (id, then exact name; a name used twice is refused) | Only in its project | Only in its project, old and new | `automation.create`, `automation.update` by project |
| Session | id or id prefix only; the title is display text | Only in its scope | Its title, which no selector reads | Starts pass the agents core (D4) |
| Agent kind | `@kind` in a prompt; `agent start KIND` | No (profile files, packages and extensions are host-wide) | No | A file the run's process writes into the profile is outside this policy (What this does not do) |


## Consequences

- A command whose run has ended fails its handshake with `auth.run_token_invalid` instead of acting as the owner. Its
  message says the run has ended and to run the command from the owner's own terminal.
- The checks resolve the target's project only for a Run principal, so owner connections pay nothing. Each local
  handshake checks its `hello.auth` on the blocking pool.

## Evidence

`crates/cli/tests/run_scope_live.rs` runs these cases through the real `massorca` and service on a temporary home, with the
fake agent as the run. Each run's session and token are read from its own terminal screen (`FAKE_AGENT_SHOW_ENV`), and each
`massorca` call carries them as the run's agent would. Run them with `cargo test -p massorca-cli --test run_scope_live`.

- D4, in scope: `agents::a_run_starts_a_child_of_another_kind_in_its_project_and_waits_for_its_result`, and
  `agents::a_run_starts_a_child_of_another_kind_with_a_model_and_an_effort_in_its_project`, which uses `agent start`
  because `agent delegate` takes no model or effort here.
- D4, outside the project: `agents::a_run_cannot_start_a_session_in_another_project_and_the_refusal_says_what_to_do`,
  `automations::a_run_runs_an_automation_of_its_own_project_and_is_refused_for_another`, and
  `orchestration::a_coordinator_run_binds_its_own_terminal_to_a_run_and_not_another_projects`.
- D4, teams: `teams::a_bot_run_delegates_within_its_team` and
  `teams::a_coordinator_run_manages_its_own_teams_board_task_that_never_started`. The refusal into another team (G-j):
  `teams::a_bot_run_is_refused_into_another_team`.
- D6: `agents::a_run_cannot_pass_launch_arguments_of_its_own` and
  `agents::a_run_cannot_redirect_its_home_but_a_harmless_variable_reaches_its_child`, whose fake kind lists `MY_FLAG`
  in `run_env` and refuses an unlisted name (G-h). Unit tests: `a_run_handle_sets_only_the_env_names_its_kind_allows`
  and `a_kind_cannot_allow_a_run_to_set_a_floor_variable` (core-agents).
- G-i: `record_scope_tests::a_run_creates_no_team_and_renames_only_a_team_in_its_scope` (server).
- G-d part 2: `teams::run_list_tests` (`team.list`, `team.show`, `task.list`, `team.board`, `team.project_list`,
  the team content reads, the own-team reads of S1, a removed workspace, the delegated children, a finished task's
  membership and a linked project's details),
  `board_tests::a_coordinator_reads_its_own_teams_board_wherever_it_runs_and_no_other_teams` (the run guard),
  `terminals::tests::a_run_lists_only_its_scopes_terminals_through_the_handler_function`,
  `list_scope::tests::a_run_lists_only_the_terminals_of_its_scope` and
  `automations::calls::tests::a_run_lists_and_reads_only_its_own_projects_automations` (server).
- D2: `agents::a_stale_run_token_fails_the_handshake_once_the_run_has_ended`.
- The owner keeps access: `agents::the_owner_keeps_the_commands_a_run_is_refused`, and the owner halves of the automation,
  orchestration and team cases.
- Child sessions from a mention: `mentions::a_mention_starts_nothing_and_the_parent_run_starts_the_child_with_massorca`. The
  sentence names `@fakeb`, a fake kind; the run then starts `fakeb` with `agent delegate`.

## Known gaps

Every gap still open, one line each: what it is, its risk, and the proposed fix. No PR is planned for any of them.

- Option B (What this does not do): a process in a run that drops its run variables acts as the owner. Risk: every
  check here is bypassed by a hostile process. Fix: run agents under an OS sandbox or a separate OS user.
- G1 Chat runs: a chat run (decision 0101) has no terminal, so its environment may lack `MASSORCA_PROFILE` and its
  `massorca` acts as the owner. Risk: a chat agent is not scoped at all. Fix: give chat runs the run's profile and
  token in their environment, as terminal runs have.
- G2 `whoami`: `device.whoami` says a run's connection is `run` but not its session or scope. Risk: an agent cannot
  learn its own scope and retries blindly. Fix: an optional session and scope field in the reply.
- G3 Shell terminals a run made: a run may open a shell in its scope but not type into it, and `terminal.create --env`
  is not checked. Risk: low; the shell stays in the run's scope. Fix: record the run that opened a terminal, let it
  type into its own shells, and check `--env` there as `agent.start` does.
- G4 Records with no workspace: Bot Teams memory and routines, and orchestration Runs, may be changed by a run for any
  team or Run (bots and team projects are checked since G-c). Risk: a run edits another team's notes or schedule;
  nothing starts without the checks above. Fix: check them by every place the team uses, as bots are.
- G-e Another team's tasks in the run's project: a run of project P can update, stop or remove another team's tasks
  linked to P. Risk: a team's Board is changed by a run of another team. Fix: the owner decides whether a Board
  closes to other teams' runs (`docs/design/pending-owner-review.md`).
- G-d2 Host reads: `host.memory`, `host.ports` and `host.forwards`, `calendar.occurrences` and `events.subscribe` show
  a run every scope's terminals, forwards, upcoming runs and change ids. Risk: a run learns other scopes exist and
  their names, never their files. Fix: filter each by the run's scope with `RunIdentity::permits`, as the G-d lists.
- G-d3 First-match membership: `find_task_by_session` takes the first task with a session and `tasks.session_id` has
  no unique index. Risk: a session linked to two tasks would get the first one's team. Fix: a migration adding a
  unique index on `tasks.session_id`.
- G-d4 Live Teams reads: no test reads `team.list`, `team.show`, the team content reads, `team.delegation_list` or
  `team.project_show` over a live run's connection. Risk: a handler that read the owner instead of the run would
  pass. Fix: live cases in `run_scope_live` for those reads.
- G-h Env floor: a run's `--env` is the kind's `run_env` allowlist over the G-b denylist floor. Risk: a kind that lists
  a credential variable the floor does not name hands it to runs. Fix: add each newly found credential variable to the
  floor, and review a kind's `run_env` in the change that adds the kind.
- G-i leftover: a run may change a team's shape (`character`) for any team. Risk: cosmetic, the room router does not
  read it. Fix: check it with `require_team_in_scope`, as the name is.
- G-k Names in scope: a run may rename its project's workspaces, and the bots, routines and team projects of a team
  whose every place is in its scope, and that team, so it can swap two names and send the owner's next line to the
  other one; it may also remove a routine of any team, which makes the owner's name unknown (refused, never
  redirected). Risk: an owner's command reaches a different target inside the run's scope. Fix: refuse a run's rename
  to a name another target of the same team or project held, and check `team.routine_rm` by every place the team uses.
