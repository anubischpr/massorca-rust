# 0175: A workspace created with a startup agent

Status: accepted, 2026-11-26.

## Context

Inventory row AG-09 asks that a new worktree or folder workspace start with the chosen agent and prompt in one step.
Until now a start into a new folder existed on the team task start (#170) and on the no-project start (0094, #288), but
`workspace.create` took no agent, so a new git worktree could not start one. The pv96 reference lets the create carry
the agent fields and keeps a failed startup terminal from failing the create, with a warning.

Before this decision a client had two calls: `workspace.create`, then `agent.start` with the new workspace id. A retry
after a lost reply could then start a second agent or find the workspace name taken.

## Decision

D1 What is kept. `workspace.create` takes an optional `startup_agent` (capability `workspace-startup-agent/1`): the
agent `kind`, and the `agent.start` options `prompt`, `chat`, `account`, `model`, `permission_mode`, `effort` and `fast`.
The workspace is created first and the agent starts in it within the same request. Git worktrees and folders are both
covered. The existing worktree options (`branch`, `base`, `existing_branch`, `refresh_base`) serve as they are; no new
create option is added.

D2 Account. `agent.start` takes `account`, the account a run uses instead of the project's choice or the kind's active
account. Only an account of the kind counts; any other id is refused with `agent.account_not_found`. A resume keeps its
own choice. The client refuses an `account` to a service that does not offer the capability, because an older service
would ignore the field and start with another account.

D3 Result. The reply is the workspace with `startup_agent`: `{ "outcome": "started", "session": ... }` or
`{ "outcome": "not_started", "code": ..., "message": ... }`. A start that fails never fails the create and never removes
the workspace the person asked for. `code` is the protocol code the start was refused with, so a client can tell
`agent.kind_not_found` from `agent.chat_unsupported`. An error reply is used only for a request refused before anything
is created (D4).

D4 Refused before anything is created: a blank `kind` (`request.invalid_params`) and a prompt that `agent.start` would
refuse (`agent.prompt_invalid`: over 8 KiB, or with a NUL or a control character). Every other failure of the start
happens after the workspace exists and is reported in the outcome.

D5 Chat. `chat: true` starts the run as `agent.chat.start` does. The wire does not fall back to a terminal (the desktop
start page does; that fallback stays in the desktop). A kind that cannot chat ends as `agent.chat_unsupported`.

D6 Repeats. The start's request id is derived from the create's: `workspace.create:<request_id>:startup-agent`. A repeated
create returns the stored workspace; its start returns the session the first call started. A repeat whose first call
never reached the start starts the agent then, because the start has its own request id.

D7 Order and access. The agent starts after the setup script has been started, without waiting for it to finish. The
start runs under the caller's scopes as `agent.start` does: both need the workspace class, and vault variables go only to
a host-admin caller.

D8 CLI. `workspace create ... --agent KIND [--prompt TEXT] [--chat] [--account NAME] [--model NAME] [--mode MODE]
[--effort LEVEL] [--fast]`. The options other than `--agent` need `--agent` (a usage error otherwise). The text output
prints the outcome: the started session with a line on how to watch its terminal, or the code and message that refused
the start. The exit code is 0 when the workspace was created, as with a setup that did not start. `--json` carries
`startup_agent`.

## Consequences

- `WorkspaceCreateParams` gains `startup_agent`, `Workspace` gains `startup_agent` in its create reply, and
  `AgentStartParams` gains `account`. All three are optional and absent on the wire when unset.
- The literal sites of those three types gained `startup_agent: None` or `account: None`.
- Follow-ups: the start does not wait for the setup script; `agent start --account`; the desktop start page could make
  one call instead of two.

## Amendment (2026-12-08): Superseded for unified launch intent by ADR 0250 (`agent.launch`)

Decision [0250](0250-agent-launch-receipt.md) introduces `agent.launch` (capability `agent-launch/1`) as the unified
launch intent RPC combining existing workspace lookup, workspace find-or-create, or no-project placement with
terminal/chat mode negotiation (including explicit fallback) and a structured `AgentLaunchReceipt` (`placement`, `mode`,
and `delivery`).

`workspace.create` with `startup_agent` remains supported as specified in D1–D8 for workspace-first callers and existing
clients, while callers seeking unified launch routing and launch receipts should use `agent.launch` (`massorca agent
launch`).
