# 0251: Automatic bring-back policies (`ask`, `auto`, `full`) and dry-run conflict pre-check

Status: accepted, 2026-12-08.

## Context

Decision [0055](0055-delegation-and-bring-back.md) introduced `agent.delegate` and manual `agent.bring_back` (`--no-ff` merge with `git merge --abort` on conflict), deferring automatic bring-back policies (`ask`, `auto`, `full`) and dry-run conflict prediction (inventory items `AUTO-32` and `GIT-30`).

Without a pre-check or policy:
- Callers had no dry-run way to predict merge conflicts without mutating or temporarily checking out files in the parent's worktree.
- Delegated children always waited for manual `agent.bring_back` even when the parent session wanted clean child branches merged automatically on completion.

## Decision

- **D1 Dry-run conflict pre-check (`core-git`).** `Git::check_merge_conflicts(dir, branch) -> MergeCheckOutcome` (`Clean` or `Conflict { paths }`) checks whether merging `refs/heads/<branch>` into `HEAD` would conflict without touching the working tree, index, or `MERGE_HEAD`.
  - On Git `>= 2.38`, it uses `git merge-tree --write-tree --name-only --no-messages -z HEAD refs/heads/<branch>`.
  - On Git `2.25..2.37` (baseline ADR 0007), it falls back to `git merge-base` + 3-argument `git merge-tree`.
  - Both `agent.bring_back` (during `merge_child`) and `agent.bring_back` with `dry_run: true` run this pre-check before invoking `git merge --no-ff`.

- **D2 Capability, protocol fields, and persistence.** Add capability `agent-bring-back-policy/1` (`capabilities::AGENT_BRING_BACK_POLICY`).
  - `BringBackPolicy` (`ask` | `auto` | `full`, with `#[serde(other)] Unknown`) and `BringBackState` (`ready` | `pending` | `merged` | `conflict` | `blocked`, with `#[serde(other)] Unknown`).
  - Migration `0251-202612080520_bring_back_policy.sql` adds `bring_back_policy`, `bring_back_state`, `bring_back_conflicts`, and `bring_back_error` columns to `agent_sessions`.
  - `SessionMeta` (flattened onto `AgentSession`) exposes these fields optionally with `#[serde(default)]`.
  - `AgentLaunchParams` adds optional `bring_back_policy`; `AgentDelegateRequest` flattens `AgentDelegateParams` with optional `bring_back_policy`; `AgentBringBackRequest` flattens `AgentBringBackParams` with `dry_run: bool`. Using flattened request envelopes preserves wire compatibility with existing clients and avoids breaking callers that construct `AgentDelegateParams` or `AgentBringBackParams` directly.
  - When `agent.delegate` omits `bring_back_policy`, the child inherits the parent session's stored `bring_back_policy` (or defaults to `ask`).

- **D3 Completion behavior by policy.**
  - **`ask` (default):** When a child completes (`done` hook or run exit), records `bring_back_state = ready` and queues the standard parent notice naming the child and `massorca agent bring-back <id>`.
  - **`auto`:** When a child completes cleanly (`done` or `exited`), records `bring_back_state = pending` and defers the parent notice so the parent stays idle while the server's `follow_bring_back` runner acquires the parent workspace git lock and executes `run_auto_bring_back` (conflict pre-check + `--no-ff` merge + parent prompt). If the parent is busy, dirty, or has conflicts, the merge is never started or is cleanly aborted, `bring_back_state` becomes `blocked` or `conflict` (storing `bring_back_conflicts` and `bring_back_error`), and the parent receives one actionable notice. Non-clean child finishes (`failed`, `stopped`, etc.) skip auto-merge, record `blocked`, and notify the parent.
  - **`full`:** Like `auto`, except when the parent (or a workspace writer) is currently working (`agent.parent_busy` / `agent.workspace_busy`), the runner keeps `bring_back_state = pending` and retries once the parent's turn or workspace writer finishes. On conflicts, it aborts cleanly, records `conflict` with conflicting paths, and notifies the parent to resolve them and run `agent bring-back`.

- **D4 CLI and docs.**
  - `massorca agent delegate` and `massorca agent launch` add `--bring-back-policy <ask|auto|full>`.
  - `massorca agent bring-back` adds `--dry-run` (alias `--check`).
  - `agent status` / `agent tree` / `agent delegate` print `bring-back policy`, `bring-back state`, `bring-back conflicts`, and `bring-back error` when present.

## Alternatives

- **Adding fields directly onto `AgentDelegateParams` and `AgentBringBackParams`:** Rejected in favor of flattened `AgentDelegateRequest` / `AgentBringBackRequest` envelopes because existing UI callers construct those param structs exhaustively without `..Default::default()`, whereas wire JSON remains flat and identical.
- **Running `git merge --no-commit --no-ff` + `git merge --abort` for dry-run pre-checks:** Rejected because it temporarily mutates working-tree files and wakes file watchers; `git merge-tree --write-tree` (with 3-arg `merge-tree` fallback) keeps the working tree and index completely untouched.

## Consequences

- `AUTO-32` and `GIT-30` now support `ask`, `auto`, and `full` policies plus dry-run conflict prediction without dirtying parent worktrees.
- Known gaps: Desktop UI controls for selecting `bring_back_policy` on the delegation dialog and displaying `bring_back_state` / `bring_back_conflicts` cards remain outside this backend/CLI decision.
