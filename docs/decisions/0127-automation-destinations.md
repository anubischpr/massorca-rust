# 0127: Automation destinations (AUTO-02, first version)

Status: accepted, 2026-11-26. An automation says where its runs work: the project's own place, a new worktree for each
run, or one existing workspace. A run that cannot start there is recorded with the reason.

## Context

Decision 0125 gave every run one worktree kept per automation for a git project, or the folder's workspace for a folder
project, chosen by the project's kind and not by the automation. The inventory (docs/inventory/automations.md, AUTO-02)
asks for an explicit destination: an existing workspace, or a new worktree per run inside a project, with a fixed
sentence for each refusal and folded history rows. Decision 0125 left destinations and the folding of repeated
unavailable rows for this version.

## Decision

- D1 Kinds. An automation's destination is `project_default` (the place decision 0125 chose), `project_worktree_per_run`
  (a new worktree for each run, titled with the automation's name, from an optional base branch) or
  `existing_workspace` (one workspace, a worktree or a folder: every run goes there).
- D2 Store. Migration step `automation destinations`, appended after `automation_runs`: columns `destination` (default
  `project_default`), `destination_workspace_id`, `destination_path` and `base_branch` on `automations`. Rows stored
  before the step read as `project_default`, so their runs keep today's place (pinned by a migration test). The
  workspace is an id with no foreign key: a removed workspace is seen at run time, not by cascade. The path is kept from
  when the destination was set, so a moved folder is noticed.
- D3 Protocol. Capability `automation-destinations/1`, registered by the server. The `destination` object is optional on
  create and update (`automation.update` replaces it when given), and always present on the automation view, with the
  workspace's name while it exists. An absent destination on create is `project_default`. A destination kind this build
  does not know decodes as `Unknown`. An older peer that omits the field keeps the project's own place.
- D4 Checks at create and update. An existing workspace must exist, belong to the automation's project, be ready and
  have its folder present; its id is stored, so an id, a name or a path given in the request resolves to the id.
  A per-run worktree needs a git project. A base branch, when set, must name a commit of that repository (its ref is
  resolved as `git` does for a base, and then checked); an unknown one is refused with
  `automation.base_branch_unknown`, and a blank one with `automation.destination_invalid`. Changing the project of an automation whose
  destination is not `project_default` needs its destination given again, since the old one names the old project.
  Refusals are `automation.destination_invalid`, or the workspace's own `workspace.not_found`.
- D5 Refusals. A run is refused before its row is written, both for a timer occurrence and for `automation.run_now`:
  - `automation.destination_removed`: the workspace is gone or being removed. "The destination workspace was removed, so
    the run did not start."
  - `automation.path_changed`: the workspace's folder is missing or its path differs from the path set at setup. "The
    destination path changed or is missing, so the run did not start."
  - `automation.repository_detached`: a per-run worktree's project folder is missing or no longer a git repository. "The
    repository is no longer attached to this host, so the run did not start."
  - `automation.no_project` (decision 0125): the project was removed. "The automation has no project, so the run did not
    start."
  A refused run is recorded as `skipped_unavailable` with its code and sentence, and the schedule still moves on.
  A workspace the service cannot reach for another reason (a lost connection, an unknown error) is not a refusal: the run
  starts and reports its own error, so loss of contact is never read as the workspace being gone.
- D6 Folding. A refusal that repeats the newest run's refusal of the same automation, with the same code and from the
  same trigger (a timer occurrence or a manual run), folds into that row: its count grows, its time becomes the latest
  occurrence, and no new number is given, so no number is reused. A refusal from the other trigger keeps its own row.
  The same rule folds the repeated `automation.no_project` rows that decision 0125 left as one row each. A run in between,
  or a different code, starts a new row.
- D7 Launch. An existing workspace is used as it is and is not announced as made. A per-run worktree is created through
  `workspace.create` (the core-workspace create path, with its setup and unique names): the automation's name as the
  name, `unique_name` so a taken name becomes `name-2`, the base branch when set, and the request id
  `automation.run-worktree:<run id>`, so a retry finds the worktree of its first try. The project's own place is
  unchanged (decision 0125, D8). Runs of a per-run destination are not removed afterwards (see the gaps).
- D8 Timer and run now. Both call the same refusal check (`features/automations/destination.rs`), in the timer's claim
  and in `automation.run_now`. The check reads the service's own records and the folder on this host, and starts no
  agent. A destination that breaks between the check and the launch is recorded `dispatch_failed` with the workspace's
  error; it is not folded, since the row is already written as dispatching.
- D9 Events and retention are unchanged (decision 0125, D13 and D14).

## CLI

- D10 `massorca automations create` takes `--workspace <WORKSPACE>` (an existing workspace: id, name or path),
  `--new-worktree` (a new worktree for each run), and `--base-branch <BRANCH>` (needs `--new-worktree`). `edit` takes the
  same three, and changes the destination only when one is given. Both refuse the flags on a host without
  `automation-destinations/1`, saying the host is too old.
- D11 Default. A create with no destination flag uses the MassOrca workspace the current directory is in, found with
  `workspace.current` on this computer (not for a remote `--host`). Its project is used when `--project` is not given,
  and `--project`, when given, must match it (the service refuses another). When no workspace resolves and no
  destination flag is given, the create keeps the project's own place when `--project` is given, and otherwise fails
  with `usage.missing_project`.
- D11a Capability gate. The enclosing-workspace default is looked up only when the host offers
  `automation-destinations/1` and the paths are local (`default_allowed`). An older host keeps the old behaviour: create
  needs `--project`, and no destination is sent.
- D12 Output. `show` prints `destination:`; `list` adds a destination column after the id. A workspace that no longer
  exists is shown by its id as "no longer exists".

## Desktop

- D13 Editor. The editor offers three choices: the project's own place, a new worktree per run (with an optional base
  branch), and an existing workspace, chosen from a select of the workspaces the shell already holds. Each label names
  its project, because the project field is free text, so the select lists all projects' workspaces rather than only the
  automation's project; the service refuses a workspace of another project. A stored workspace that no longer exists is
  shown as "(removed)" in the select.
- D13a Edits. An edit sends the destination only when the person changed it or the project (the service needs it again
  then). An untouched destination is omitted, so a stored workspace that is gone does not block a prompt-only edit, and
  an unknown destination kind from a newer peer survives a rename. A new automation always sends one.
- D13b Older hosts. Without `automation-destinations/1` the editor hides the picker behind a note and sends no
  destination, on create and edit alike.
- D14 Page. Each automation's line names its destination beside the project and the next run.

## Not in this version

- Session reuse for existing-workspace automations (AUTO-06) and the `--fresh-session` switch.
- Remote and SSH destinations, host ownership and fencing (AUTO-08, AUTO-09): the destination check runs on this host only.
- Removing the worktrees that per-run destinations leave behind; a per-run destination keeps each run's worktree.
- A select limited to the automation's own project. The project field is free text, so the select cannot follow it
  without a rebuild on every keystroke; the service enforces the project instead (D13).
- The check and the launch are not atomic: a race between them is recorded `dispatch_failed`, not as a refusal (D8).

## Launch (AUTO-06): extra arguments and session reuse

- D15 Store. One migration step appended to the list adds `extra_args` (a JSON array of strings, NULL when none) and
  `reuse_session` (0 or 1, default 0) to `automations`. Rows stored before it run as before. The definition write
  carries both and still never writes `next_run_at` or `last_run_at`.
- D16 Extra arguments. A run's agent starts with them after its own arguments, through the same `agent.start` path the
  CLI's `agent start -- ARGS` uses. Only the kinds `claude`, `codex`, `codebuddy`, `cursor`, `grok` and `omp` take them,
  and only `--model`, `--effort` and `--add-dir`, each with a value (`--flag value` or `--flag=value`). At most 16
  arguments of 512 characters. Anything else is refused with `automation.extra_args_invalid` and a message that names
  the rule, never the value. A control character anywhere in an argument, flag or value, is refused. `--add-dir` names a
  folder inside the run's workspace or the automation's project once links are resolved; `..` and a folder outside are
  refused, and the check runs again at each start. `--effort` is not passed as an argument: its level reaches the start
  as `AgentStartParams.effort`, and the kind's declared effort builds the launch line (codex: `-c model_reasoning_effort=
  <level>`). A kind that declares no effort refuses `--effort` with `agent.option_unsupported`, at creation and edit when
  the agents domain lists the kind and again at the start; a level the kind does not list is refused without its value,
  and `--effort` given twice is refused. Other arguments reach the start as `agent.start` passes them, and the stricter
  rule is the automation's. Arguments are never logged.
- D17 Reuse rules. Reuse needs an existing-workspace destination and cannot be combined with extra arguments. Each
  breach is refused with `automation.reuse_invalid`: "Session reuse requires an existing workspace target." and
  "Extra arguments cannot be combined with session reuse." A reused session that no longer matches the automation's
  destination workspace or agent kind is not reused: the run starts fresh and records that session in
  `fallback_from_session`. A session another run holds in progress refuses the run as `agent.busy`.
- D18 Reuse runs. The first run starts a session as a fresh run does. A later run submits the automation's prompt to the
  session of its newest run that has one, with `agent.prompt` through the core API, not `agent.resume`: `agent.prompt`
  continues a live session, while `agent.resume` restarts an exited one. A session the host cannot prove either way is
  not evidence it ended: it is treated as live, and the prompt decides. A session the host cannot read at all fails the
  run, since its kind and workspace cannot be checked. Before the prompt is typed the run is claimed with its session and
  the time its prompt is recorded; only a Done later than that time completes it, so an older Done never does, and an
  exit fails it. A failed prompt is `dispatch_failed` with the agent's error.
- D18a Fallback. A session that has exited, or that the agents domain no longer knows, does not end the run. The run
  starts a fresh session in the automation's existing workspace, as the first run does, and records the ended session in
  `fallback_from_session` on its row (the protocol shows it on the run). A fallback is possible whenever the destination
  is an existing workspace that is set, which reuse already requires; only when that is not so is the run refused, before
  its row is written, with `automation.session_gone` and the sentence "The session this automation reuses has ended, so
  the run did not start." That refusal is recorded as a skipped row and folds like other refusals. The fallback is
  recorded by the claim before the fresh session starts, so a restart that finds that session by its request id keeps
  it. A reusing run that stopped after its prompt was recorded is attached at the next start when the agent reported
  activity since, and otherwise settled as interrupted once.
- D19 Capability. `automation-launch/1`, registered by the server. The CLI refuses the launch flags on a host without it,
  and the desktop replaces the fields with a note and sends none of them.
- D20 Interpretation. The inventory says later runs go to the previous live session "when it is still available": a
  live session takes the prompt, and an ended one gets a fresh session for that run (D18a). `--fresh-session` turns reuse
  off, as the inventory names it.
- Gaps. A run that falls back is not announced in the CLI's run table, only in the run's JSON. A session serves one run in progress at a time: a run that finds it held by another is refused as `agent.busy`, and
  a session's Done completes only the run it belongs to. Whether `--effort` suits `codex` is not checked against the
  codex CLI: the codex kind declares its effort as `-c model_reasoning_effort=<level>`, so `codex` may refuse `--effort`. The desktop splits extra arguments on spaces; quoted values are not supported. Session reuse is covered
  by the fake agent only, not by a real agent.
