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
- D3 Permissions. A run holds every permission class, as the owner does; there are no per-device or per-run tiers.
  What changes is where it may create things.
- D4 Scope. For a Run principal, the service refuses with `permission.run_scope` anything that would start a session,
  open a terminal or create a workspace outside the run's project: `agent.start` (a start with no workspace is in no
  project, so it is refused), `agent.resume`, `agent.fork`, `agent.delegate` (the parent's project),
  `workspace.create`, `terminal.create`, `automation.run_now`, `automation.create`, `automation.update` (the old and
  the new project), `automation.enable`, and binding a terminal in `orchestration.run_create` and `run_use`. Inside the
  project all of them work as before, so a coordinator still makes worktrees and sibling workspaces and drives children
  there. `team.delegate` already proves the run with its token; over a run's connection it must name that run's own
  session. Its child keeps the parent's project or gets none, as decision 0128 sets.
- D5 Message. The refusal names the method, the project asked for, the run's own workspace and project, and the way
  out: use the run's workspace or another of its project, or ask the owner to do it from their own client. `data`
  carries `session`, `workspace`, `project` and `requested_project`.
- D6 Vault. A session started over a run's connection gets no vault grant, though the run holds host-admin:
  `SecretGrant::Withhold` for every start, resume, fork, delegation, chat start, task start or routine made by a Run
  principal. Only the owner's own client asks for the vault.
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
- G2 Not yet project-scoped. `agent.chat.start`, Teams task starts and room routing, and `agent.prompt` into a live run
  of another project accept a Run principal anywhere. The first three withhold the vault from a run (D6); a prompt
  drives a run that may already hold it.
- G3 `whoami`. `device.whoami` reports a run's connection as `device` with every scope; it should say `run`.

## Consequences

- A command whose run has ended fails its handshake with `auth.run_token_invalid` instead of acting as the owner. Its
  message says the run has ended and to run the command from the owner's own terminal.
- The checks resolve the target's project only for a Run principal, so owner connections pay nothing. Each local
  handshake checks its `hello.auth` on the blocking pool.
