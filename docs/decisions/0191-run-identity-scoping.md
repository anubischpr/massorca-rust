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
    a later start acts on, by every place the team uses; `team.project_add` and `team.project_update` by where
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
  `agent.start` env (`--env`) sets no variable that redirects a home, a credential, a vendor endpoint or config, or
  names the run (`request.invalid_params`): every name the vault refuses (decision 0071, 0174 A5: `PATH`, `HOME`,
  `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, temp folders, loaders, trust stores, proxies, every `*_BASE_URL`), the
  `MASSORCA_` and `XDG_` prefixes; the `_KEY`, `_KEY_ID`, `_TOKEN`, `_TOKEN_FILE`, `_SECRET`, `_PASSWORD`,
  `_CREDENTIALS`, `_PROFILE`, `HOME` (so `GNUPGHOME` too), `_CONFIG_DIR`, `_CONFIG_FILE`, `_BASE_URL`, `_API_URL`,
  `_ENDPOINT`, `_HOST` and `_PROXY` suffixes; `KUBECONFIG`, `DOCKER_CONFIG`, `ZDOTDIR` and `CLOUDSDK_CONFIG`; and every
  variable a
  declared kind names: its credential home (`credentials.home_env`), the
  vendor override of each credential source, the variables it strips for a profile home or an account sign-in, its
  transcript folder variable and its inherited session markers. The names come from every declared kind, not only the
  one started, so a run cannot point one kind at another kind's home. A kind needs none of them from a start: its home,
  credentials and endpoint come from the profile and the owner's standing settings. The rule is deliberately broad
  and refuses some harmless names (`JAVA_HOME`, a `*_HOST` that is only a label): a run that needs one asks the owner
  to start the agent. The owner's env is unchanged.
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
the vault. A real boundary needs an OS sandbox or another OS user for runs (option B).

Named gaps, each a follow-up row:

- G1 Chat runs. A chat run (decision 0101) is not started in a terminal, so its environment may lack
  `MASSORCA_PROFILE`; its `massorca` then sends no run identity and acts as the owner.
- G2 `whoami`. `device.whoami` reports a run's connection as `run`, but not yet its session and scope; that needs an
  optional field in the protocol.
- G3 Shell terminals a run made. A run may open a shell terminal in its scope, but may not type into it, since only an
  agent run's terminal is recorded. Its own shell stays its own.
- G4 Records. Bot Teams records (bots, memory, team projects) and orchestration Runs have no workspace; a run may
  change those of any team or Run, except a bot or a team project, which since G-c a run changes only where the
  change takes effect in its scope (D4). Nothing they hold starts work without passing the checks above.
- G-a (fixed, 2026-11-30) The run guard failed open on a missing or unresolved place and read only the first place
  key, so a raw client could name its own session on another method. It now fails closed and checks every key.
- G-e Accepted for now: a run in project P can update, stop or remove another team's tasks linked to P, which
  follows "the project is the scope". Whether a team's Board should be closed to runs of other teams is an owner
  decision in `docs/design/pending-owner-review.md`.
- G-f (fixed, 2026-11-30) A bot could stop a teammate's run outside its scope through team membership. `task.stop`
  now checks the workspace the task's session runs in, else the task's place, never membership (D4); `task.done`,
  `reopen`, `rm` and `update` keep team membership.
- G-g (fixed, 2026-11-30) `task.show` on a task that never started, and `task.list --project`, were refused for a
  run. The guard now reads an unstarted task where its team runs it, and the `project` of `task.list`, `team.board`
  and `team.project_show` as the named team's project (D4). Both stay scoped: another team's task or project, or one
  linked to a project outside the run's scope, is refused.
- G-d (part 1 fixed, part 2 open) What a run's lists show. With no place named, these reads return the same as for the owner:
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
  id and nothing else of the parent. Part 2 (open):
  `task.list`, `team.board`, `team.project_list` and `team.show` still show a run items outside its scope; they follow
  the Board PR that edits the Teams files, and are left out of this change.
- G-b (fixed, 2026-11-30) `agent.start --env` names were not checked for a run. The rule is in D6: no home,
  credential, vendor endpoint, config or `MASSORCA_*` name, derived from the vault's refused names, a fixed set of
  prefixes, suffixes and names, and every variable the declared kinds name. It is deliberately broad: a run asks the
  owner for anything else. `terminal.create --env` is not checked: a shell
  a run opens in its scope is not an agent run (G3).
- G-h (open) The refused env names of G-b grew one review finding at a time, which is the shape of a denylist: the
  next credential or config variable nobody listed passes. A run's `--env` should instead move to an allowlist of the
  variables a kind declares it needs. That is proposed as the next security PR after the live-run test; it is not
  started.
- G-i (open) `team.update` checks only the `access` field and `team.create` is open, so a run can rename any team and
  create one under the old name. An owner's `@team:Name` line then files its Todo task in the run's team, where the
  run reads it. It starts nothing, so it is an information leak, not an out-of-scope start. The fix is to check a
  run's team rename with `require_team_in_scope`.
- G-c (fixed, 2026-11-30) `team.bot_add`, `team.bot_rm`, `team.bot_update`, `team.project_add` and
  `team.project_update` were open to a run, so a run could add a bot of its choosing to any team, or repoint its team
  project's `source_project` to another project and then `team.delegate`, which made the child's worktree there
  before the core refused the spawn. These methods are now checked by their handlers where the change takes effect
  (D4), and `team.delegate` checks a writing child's place before the child is stored or anything is made.

## Consequences

- A command whose run has ended fails its handshake with `auth.run_token_invalid` instead of acting as the owner. Its
  message says the run has ended and to run the command from the owner's own terminal.
- The checks resolve the target's project only for a Run principal, so owner connections pay nothing. Each local
  handshake checks its `hello.auth` on the blocking pool.
