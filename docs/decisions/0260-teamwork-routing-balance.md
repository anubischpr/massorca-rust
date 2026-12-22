# 0260: Teamwork SW-02 load balancing, fairness penalties, and parallel usage refresh

Status: accepted, 2026-12-21. Extends decisions 0247 (`auto-route/1`) and 0259 (`teamwork/1`).

## Context

In Teamwork Run #1 (Observation 4), all 11 dispatches routed to `antigravity` even though `claude` was at 1% weekly
utilization and `codex` was at 0% weekly utilization while `antigravity` sat at 20%. Root-cause analysis identified
five compounding factors:

1. **Phantom live load on idle `ChatRun`s** (fixed in M1-T1 via `ChatRun::is_working()`).
2. **`BATCH_LOAD_PENALTY_PCT` (`8.0%`) was smaller than `RESET_HORIZON_WEIGHT_PCT` (`10.0%`)**: a provider whose 5h
   window reset sooner (`-5.0%` adjustment) could hold an active task (`+8.0%`) and still outscore a fresh provider
   whose weekly window reset in 6+ days (`+5.0%`).
3. **No per-kind concurrency cap for parallel waves**: nothing prevented multiple concurrent tasks in a wave from
   stacking onto the same Frontier kind when utilization gaps or reset adjustments aligned.
4. **No run-history fairness across sequential waves/auditors**: once a wave finished and live load reset to `0`, the
   router had no memory of which kinds had already carried the Run, snapping sequential tasks and auditors back to the
   same kind.
5. **Double tie-break bias and sequential usage refresh**: ties fell back to `parent_kind` (the Orchestrator's kind)
   and then raw alphabetical order (`"antigravity" < "claude" < "codex"`), while `usage::refresh_missing_or_stale`
   refreshed due providers sequentially inside one 3-second timeout so later providers often stayed stale.

## Decision

- **Load-balancing pressure formula (`crates/server/src/features/agent_routing/mod.rs`):**
  - Keep `CUTOFF_UTILIZATION_PCT = 90.0%`, `STALE_FALLBACK_UTILIZATION_PCT = 60.0%`, and
    `RESET_HORIZON_WEIGHT_PCT = 10.0%` (`-5.0..=+5.0%`).
  - Raise `BATCH_LOAD_PENALTY_PCT` from `8.0%` to **`25.0%`** per active concurrent task for Frontier kinds (and
    `SECONDARY_BATCH_LOAD_PENALTY_PCT` from `16.0%` to **`35.0%`** for Secondary kinds), cleanly dominating the
    `10.0%` reset-horizon range.
  - Add **run-history fairness penalty** for Teamwork dispatches (`TeamworkBalance`):
    - Count per-kind non-orchestrator, non-cancelled dispatches in the current Run (`run_history`).
    - Compute each eligible candidate's excess relative to the minimum `run_history` among eligible candidates of the
      same `AgentTier` (`Frontier` or `Secondary`): `excess = run_history.saturating_sub(min_tier_history)`.
    - Add `min(excess * 12.0%, 36.0%)` (`RUN_HISTORY_PENALTY_PCT = 12.0%`, `MAX_RUN_HISTORY_PENALTY_PCT = 36.0%`) to
      `effective_pressure`. Normalizing per tier prevents long Runs from inflating Frontier pressure above Secondary
      fallbacks, while `12.0% > 10.0%` ensures sequential waves and auditors rotate across providers even under
      opposite reset horizons.
  - Effective pressure for an eligible candidate is:
    ```text
    effective_pressure = utilization_pct
                       + reset_adjustment(-5.0..=+5.0)
                       + active_load * per_load_penalty(25.0 | 35.0)
                       + min(tier_history_excess * 12.0, 36.0)
                       + capability_penalty
    ```
  - Exclude the Run's own Orchestrator/origin session IDs from active worker load when routing worker dispatches so
    the Orchestrator's brief mid-turn CLI invocation does not consume a wave slot on its own provider.
- **Per-kind concurrency cap for Teamwork waves:**
  - When `max_parallel > 0` and at least two Frontier kinds are eligible (`utilization_pct < 90.0%`), compute
    `cap = ceil(max_parallel / eligible_frontier_kinds)`.
  - While at least one eligible Frontier kind has `active_load < cap`, Frontier kinds with `active_load >= cap` are
    marked `cap_exceeded` and sort after uncapped candidates.
  - If all eligible Frontier kinds are already at or above `cap` (or another kind hit the `>= 90%` cutoff / became
    unavailable, shrinking `eligible_frontier_kinds` and widening `cap`), routing overflows gracefully across any
    remaining eligible Frontier kinds by `effective_pressure` rather than refusing or dumping Heavy/Balanced writes
    onto Secondary agents.
- **Unbiased Teamwork tie-break order:**
  - Single-shot `agent.delegate --auto` and `team.delegate --auto` keep ADR 0247's tie-break order (`parent_kind`,
    `default_kind`, alphabetical).
  - Teamwork balanced routing (`TeamworkBalance`) eliminates `parent_kind` and alphabetical bias, sorting eligible
    candidates by:
    1. `cap_exceeded` (`false` before `true`)
    2. `effective_pressure` ascending
    3. `AgentTier::Frontier` before `AgentTier::Secondary` when `prefer_frontier` holds (Heavy or non-read-only)
    4. Lowest `run_history` dispatch count (`tie_break_used = "run_history"`)
    5. Lowest `active_load` (`tie_break_used = "active_load"`)
    6. Deterministic per-tier modular rotation seeded by `FNV1a(run_id) + total_run_dispatches`
       (`tie_break_used = "rotation"`)
- **Gemini model priority preserved:**
  - `model_rank` continues prioritizing `gemini-helium` above `gemini-4-hydrogen` for Lightweight and Balanced
    fallback tiers regardless of discovery listing order.
- **Observability (`decision_note`):**
  - `TeamworkWorkerSelection` returns both `AutoRouteDecision` and formatted `decision_note` (including effective
    pressure, active load, run history, cap status, tie-break rule, model, effort, and task profile).
  - `orchestration/dispatch.rs` emits structured `tracing::info!` logs with `routing_note` and persists the note on
    the spawned session via `agents.record_run_note`.
- **Parallel pre-routing usage refresh (`crates/server/src/features/usage.rs`):**
  - `refresh_missing_or_stale` fetches all due or in-flight accounts concurrently using `tokio::task::JoinSet`,
    bounding both each provider task and the overall refresh by `timeout`, and waits on host-level completion signals
    (`antigravity`, `gentle-shell`) while preserving backoff and cooldown rules (`asked = false`).

## Alternatives

- **Unbounded raw `run_history * penalty` without per-tier normalization:** Rejected because in a 15–30 task Run,
  Frontier kinds would accumulate `60%..120%+` penalties and lose Balanced/Heavy write tasks to a `0`-history
  Secondary agent.
- **Hard-rejecting dispatches when `active_load >= cap`:** Rejected because an unrelated live session or a wave
  burst with one exhausted provider must overflow smoothly onto remaining providers with quota headroom.
- **Replacing ADR 0247 tie-breaks globally for `agent.delegate --auto`:** Rejected to avoid breaking single-shot
  delegation contracts and existing tests; unbiased rotation applies specifically to Teamwork balanced routing.

## Consequences

- Parallel Teamwork waves with `max_parallel = 3` and three healthy Frontier providers distribute 1 worker per
  provider (`codex`, `claude`, `antigravity`) instead of piling onto one provider.
- Sequential tasks and milestone auditors rotate fairly across eligible providers via Run dispatch history.
- Stale usage snapshots across `claude`, `codex`, and `antigravity` refresh in parallel within the single 3-second
  pre-dispatch window.
- Every auto-routed Teamwork dispatch records a human-readable routing rationale in both server logs and the worker
  session's `run_notes`.
