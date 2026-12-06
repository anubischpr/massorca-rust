# 0247: Automatic quota-headroom routing in delegation

Status: accepted, 2026-12-06.

## Context

`agent.delegate` (decision 0055) previously always defaulted the child session's agent kind to the parent's kind unless `--kind` was named, and `team.delegate` (decision 0128) routed only by explicit `--bot` or keyword competence matching. Neither consulted cached `usage/1` quota headroom (`crates/server/src/features/usage.rs`, decisions 0154 and 0158).

Owner decision Q5 (2026-12-06) settled the automatic routing rules (`AUTO-20`):

- Route strictly by remaining `usage/1` quota headroom (no pricing tables or external polling on delegate calls).
- Enable `--auto` on `agent.delegate` and opt-in `--auto` on `team.delegate`.
- Apply deterministic scoring, stale/absent fallback, `>= 90%` cutoff, and tie-breaking rules.

## Decision

- **Read-only cache access (`UsageBook::cached_snapshots`):** Delegation reads only cached `usage/1` readings from `UsageBook` without mutating cache entries, waking the background refresher, bypassing rate limits, or triggering vendor/CLI polling. For each candidate kind, account resolution matches `start_session` (`resolve_home`): the project's chosen account (`get_agent_account_choice`), else the kind's active account (`get_active_agent_account`), else the `host` row (`HOST_ACCOUNT`) when the kind uses host-level or no-account usage.
- **Eligible candidates:**
  - `agent.delegate --auto`: every enabled, valid, detected kind in the catalog whose declaration and standing settings resolve a program, satisfies the call's `permission_mode` (never a bypass mode inside an agent run), `model`, `effort`, `fast`, and initial-prompt rules, and has a usable account (or needs none).
  - `team.delegate --auto`: every teammate bot in the target team (excluding the caller bot in its own team) whose `bot.kind` is startable and has a usable account for the target workspace's project.
- **Utilization formula:**
  1. Compute worst utilization from cached `5h` (`WindowKind::Session`) and `weekly` (`WindowKind::Weekly`) windows (`max(five_hour_pct, weekly_pct)`).
  2. When neither `5h` nor `weekly` exists, fall back to the `30d` window (`WindowKind::Monthly`).
  3. When a candidate's reading is absent, stale (past `KEPT_MS` = 30 minutes, or `KEPT_LIMITED_MS` = 24 hours for limited windows), in a non-data state (`pending`, `no_data`, `signed_out`, `update_required`, `key_refused`), or in `error`/`refreshing` without a usable recent kept reading, score it as **`60.0%` utilized** and mark `stale_fallback: true`.
  4. Any candidate at **`>= 90.0%` utilized** (`<= 10.0%` remaining headroom) is **ineligible**. If every candidate is `>= 90.0%` (or none is eligible), refuse the delegation with **`agent.no_eligible_agent`** and structured `data` (`cutoff_pct: 90.0`, `candidates`) rather than silently overriding the guard.
  5. Pick the eligible candidate with the **lowest utilization** (highest remaining headroom).
- **Deterministic tie-breaker:**
  1. Parent agent's kind (`parent.kind` / caller bot's `kind`)
  2. `agents.default_kind` setting (falling back to legacy `agents.default`, then `claude`)
  3. Alphabetical `kind_id` ascending
  - For `team.delegate --auto`, when tied candidates share the winning kind, break remaining ties by competence word-match count descending, then `bot.name` ascending.
- **Protocol, client, and CLI:**
  - Capability `auto-route/1` (`AUTO_ROUTE`). Clients reject `auto: true` with `ClientError::CapabilityMissing` if the service does not offer `auto-route/1`.
  - Additive `auto: bool` (`#[serde(default, skip_serializing_if = "is_false")]`) on `AgentDelegateParams` and `TeamDelegateParams`. Combining `auto: true` with explicit `kind` (`agent.delegate`) or `bot` (`team.delegate`) is refused with `request.invalid_params`.
  - Additive `routing: Option<AutoRouteDecision>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`) on `AgentDelegated` and `TeamDelegated`, carrying `chosen_kind`, `utilization_pct`, `window`, `stale_fallback`, `tie_break_used`, `reason`, and `candidates`. The server also appends a single-line routing note to the child session's run notes (`run_notes`).
  - CLI adds `--auto` (conflicting with `--kind` / `--bot`) to `massorca agent delegate` and `massorca team delegate`.

## Alternatives

- **Including cost/pricing tables or prompting an advisor model:** Rejected per owner decision Q5 (`AUTO-20`); `usage/1` quota headroom alone is deterministic, zero-latency, and independent of external API calls.
- **Polling vendor endpoints on every delegate call:** Rejected because it would bypass `usage/1` rate-limit and backoff invariants and add seconds of latency to every delegation.

## Consequences

- `agent.delegate` without `--auto` keeps defaulting to the parent's kind; `team.delegate` without `--auto` keeps explicit `--bot` and keyword competence routing unchanged.
- Desktop UI integration (`"Automatic"` option in the delegation card) follows in unit `I12-2`.
