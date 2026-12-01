# 0195: A run's writing child never takes its parent's workspace

Status: accepted, 2026-12-01. Closes the last open gap of AG-26 (delegated child sessions): a run could still pass
`same_workspace` for a writing child.

## Context

- The AG-26 acceptance words, as the inventory states them: the current worktree is used "only for read-only work, a
  plain folder, or a manual pick on the card, and then the parent waits" (`docs/inventory/first-version.md`), and "two
  sessions never write in the same worktree at the same time" (`docs/inventory/agents.md`, AG-26, owner direction
  2026-11-12, rules 2 and 3).
- Decision [0170](0170-delegated-children-report-back.md) made that manual pick `same_workspace` (CLI
  `--same-workspace`): a writing child runs in the parent's worktree and the parent waits. The hold keeps prompts from
  reaching the parent. It does not stop the parent's own turn from editing the worktree while the child writes.
- Decision [0191](0191-run-identity-scoping.md) gives an agent run its own principal, but a run holds every permission
  class the owner holds (its D3). Nothing stopped a run from setting the pick on its own writing child.

## Decision

- **D1 Refusal.** `agent.delegate` from an agent run is refused with `permission.run_scope` when `same_workspace` is set
  and `read_only` is not. The message names the run's session, says to delegate without `--same-workspace`, or with
  `--read-only` when the child only reads, and says the owner can pick the workspace from their own client. `data`
  carries `session`, the run's session.
- **D2 Where.** The check is in the server's `agent.delegate` handler, on the caller's principal, after the parent-token
  check and before any child is made. It applies to every workspace kind. In a plain folder the pick changes nothing,
  so a run loses nothing it could use.
- **D3 What stays open to a run.** A read-only child may pass `same_workspace`; it runs in the parent's workspace
  whatever the flag says. A writing child without the flag gets a worktree of its own, as before.
- **D4 Owner and devices.** The owner's CLI and the desktop delegation card keep the manual pick, and paired devices
  keep the access they have (0191 D3 and its network rule). The pick stays the person's decision.
- **D5 Rejected alternative.** Allowing a run's writing pick only while the parent is read-only or idle. The check is a
  snapshot: the parent can start a turn right after it, and a running turn can write to the worktree at any time.

## Consequences

- A run that wants a writing helper delegates a worktree child and brings its commits back with `agent bring-back`.
  It cannot make two writers share one worktree.
- A writing child of a plain folder still shares the folder, as decision 0170 says, so runs in folders see no change.
- The owner's behaviour is unchanged.
- Like 0191, this is a policy for cooperating runs. A process that drops its run identity connects as the owner, and
  this rule does not stop it.

## Evidence

- `crates/server/src/features/agents.rs`: unit tests `a_run_may_not_pick_its_parents_workspace_for_a_writing_child`,
  `a_run_read_only_child_may_take_the_parents_workspace`, `a_run_writing_child_without_the_pick_is_not_refused`, and
  `the_owner_and_a_paired_device_keep_the_pick_for_a_writing_child`.
- `crates/cli/tests/run_scope_live/agents.rs`, over a real run token:
  `a_run_cannot_share_its_workspace_with_a_writing_child_and_the_refusal_says_what_to_do`,
  `a_run_may_share_its_workspace_only_with_a_read_only_child`, and
  `a_run_writing_child_without_the_pick_gets_a_worktree_of_its_own`.
- `crates/cli/tests/agent_delegation.rs`: `the_owner_may_still_pick_its_worktree_for_a_writing_child`.
