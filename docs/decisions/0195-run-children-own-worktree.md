# 0195: A run's writing child never shares its parent's worktree

Status: accepted, 2026-12-01; narrowed the same day to worktree parents. Core enforcement of read-only is an open gap
(see Open gaps). It is not closed by this decision.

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

- **D1 Refusal.** `agent.delegate` from an agent run is refused with `permission.run_scope` when `same_workspace` is set,
  `read_only` is not, and the parent's workspace is a git worktree. The message names the run's session, says to
  delegate without `--same-workspace`, or with `--read-only` when the child only reads, and says the owner can pick the
  parent's worktree from their own client. `data` carries `session`.
- **D2 Where.** The check runs in the server's `agent.delegate` handler, after the parent-token check and before any
  child is made. It reads the parent's workspace kind from the store. An unknown workspace counts as a worktree, so the
  pick is refused (fail closed). Only a run's writing pick reads the kind; every other call passes without a lookup.
- **D3 Plain folder.** Not refused. The row allows "a plain folder" as a place a child may use the current workspace
  (`docs/inventory/agents.md`, AG-26, rule 2), and core shares a folder with every writing child whatever the flag
  (`crates/core-agents/src/sessions/delegation.rs` ~226, decision 0161). In a folder the pick changes nothing, so a
  refusal would only mislead the run.
- **D4 Read-only children.** A read-only child may pass `same_workspace`: core places it in the parent's workspace
  whatever the flag says. Whether it may write is not decided here; see Open gaps.
- **D5 Owner and devices.** The owner's CLI and the desktop delegation card keep the pick, and paired devices keep the
  access they have (0191 D3 and its network rule). The pick stays the person's decision.
- **D6 Rejected alternative.** Allowing a run's writing pick only while the parent is read-only or idle. The check is a
  snapshot: the parent can start a turn right after it, and a running turn can write to the worktree at any time.

## Open gaps

- **G-RO (open; core, owner: the agents session).** `read_only` is not enforced as a non-writing mode. Verified in the
  code:
  - `crates/core-agents/src/modes.rs` 65-66: `plan_start` with no requested mode gives the kind's vendor default.
  - `crates/core-agents/src/sessions/delegation.rs` ~258: `read_only` reaches the start, but no mode is chosen from it.
    So a read-only child runs in the kind's default mode, which may write.
  - `crates/core-agents/src/sessions.rs` ~1754: `set_mode` switches a session to any declared mode with no read-only
    check. `resume_at` (sessions.rs ~1079) takes a permission mode; its read-only checks (sessions.rs ~1176 and ~1194)
    only count writers.
  - `crates/core-agents/src/sessions/fork.rs` ~101: a fork copies `read_only`, so a fork inherits the same gap.
  - `crates/core-agents/src/sessions.rs` ~2522 and ~2684: the one-writer rule skips read-only sessions, which assumes
    they do not write.
  - `crates/server/src/features/teams/team_delegate.rs` ~552: a read-only team child falls back to the vendor default
    when its kind declares no plan mode.
- Consequence until G-RO closes: `--read-only` alone can place a child that may write in the parent's worktree. This
  rule does not cover that path, so no read-only child may be treated as harmless.

## Consequences

- A run that wants a writing helper delegates a worktree child and brings its commits back with `agent bring-back`. It
  cannot make two writers share one worktree.
- A writing child of a plain folder still shares the folder, as decision 0170 says, so runs in folders see no change.
- The owner's behaviour is unchanged.
- Like 0191, this is a policy for cooperating runs. A process that drops its run identity connects as the owner, and
  this rule does not stop it.

## Evidence

- `crates/server/src/features/agents.rs` unit tests: `a_run_may_not_pick_a_worktree_parents_workspace_for_a_writing_child`,
  `a_run_may_pick_a_plain_folder_parents_workspace_for_a_writing_child`,
  `a_run_read_only_child_may_take_the_parents_workspace`, `a_run_writing_child_without_the_pick_is_not_refused`, and
  `the_owner_and_a_paired_device_keep_the_pick_for_a_writing_child`.
- `crates/server/src/features/agents/scope_tests.rs`:
  `a_run_pick_is_refused_for_a_worktree_parent_and_allowed_for_a_folder_parent`, which runs the check the handler calls
  on a store-backed service.
- `crates/cli/tests/run_scope_live/agents.rs`, over a real run token:
  `a_run_cannot_share_its_workspace_with_a_writing_child_and_the_refusal_says_what_to_do`,
  `a_run_may_share_its_workspace_only_with_a_read_only_child`,
  `a_run_writing_child_without_the_pick_gets_a_worktree_of_its_own`, and
  `a_run_in_a_plain_folder_may_pass_same_workspace_for_a_writing_child`.
- `crates/cli/tests/agent_delegation.rs`: `the_owner_may_still_pick_its_worktree_for_a_writing_child`.
