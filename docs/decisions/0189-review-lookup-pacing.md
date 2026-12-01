# 0189: Review lookup pacing and rate limits

Status: accepted, 2026-11-30.

## Context

Decision 0186 looks up a branch's review with one `gh pr list` call and keeps the answer for 45 seconds. Nothing stops
those calls when GitHub refuses them for its rate limit: every panel repaint after the cache expires asks again, each
refusal spends another call of a budget that is already gone, and the panel loses the review it was showing. SCM-08
asks for status that "stays current within rate limits and shows the last known state on failure". This decision is
the first part of SCM-08: the pause, the last known answer and the budget. The background refresh queue (a bounded
number of refreshes per window, visible workspaces first) comes in a later change on top of it.

## Decision

A new capability, `hosted-review-pacing/1`, provider-neutral by name like 0186:

| Method | Params | Result | Permission |
| --- | --- | --- | --- |
| `hosted_review.rate_limit` | optional `force` (default `false`) | the budget of the host's `gh` identity | read |

The result carries `provider` (`github`), `state` (`available`, `unavailable`, `unknown`), `buckets` (each `name`
(`core`, `search`, `graphql`), `limit`, `remaining`, `reset_at` in Unix seconds), `read_at`, `paused_until` (Unix
seconds, while branch lookups are paused) and `diagnostic`, a short sentence for a person that never repeats the tool's
output. `gh api rate_limit` is the read: GitHub counts it against no budget. It runs in the neutral temporary folder
with the token variables removed, like every 0186 command, and the service never reads or keeps a token.

- **Kept budget.** The budget is kept for 30 seconds per host. A failed read is kept too, so a host whose `gh` refuses
  the probe does not run it on every call. A budget is read again once any bucket's reset time has passed (a snapshot
  from before its reset is expired), or when the caller passes `force`.
- **Pause.** When `gh` refuses a branch lookup for GitHub's primary or secondary rate limit (its `API rate limit
  exceeded` or `secondary rate limit` message, or HTTP 429), the service reads the budget once with `force` and pauses
  every branch lookup on the host until the latest reset of the spent budgets a lookup uses (core, and GraphQL, which
  `gh pr list --json` calls); with neither spent, for 60 seconds. No pause lasts longer than an hour, whatever the clock
  or the answer says, and a later refusal never shortens a running pause or reads the budget again. While paused, no
  lookup runs `gh`.
- **Last known answer.** The service keeps the last answer the provider gave for each branch (at most 128 branches, the
  oldest dropped first, all in memory). When the provider is rate-limited, paused, or cannot answer (a timeout, a
  network failure, an unreadable answer), `hosted_review.for_branch` returns that answer with a `stale` mark: `reason`
  (`rate_limited`, `unavailable`), `answered_at` and, when known, `retry_at`. With no earlier answer, the refusal stays
  an error: `hosted_review.unavailable`, whose message says the rate limit is reached when it is. A missing or
  logged-out tool is never covered by a last known answer, so the empty states of 0186 still show.
- **Creating.** `hosted_review.creation_eligibility` treats a last known "no review" as an unavailable lookup, so a
  review created since cannot be duplicated; a last known review still blocks creation as an existing review.

`stale` is optional on the `review` and `no_review` outcomes, so older clients ignore it and older hosts never send it;
an unknown `reason` reads as `unknown`. `massorca review budget [--force]` prints one line per bucket, the pause and the
diagnostic, and `massorca review show` prints a line under a last known answer.

## Consequences

- A rate-limited host stops spending calls on refusals and keeps showing the last review it saw, marked as stale.
- Only GitHub has a budget reader; a GitLab budget, the GitHub Enterprise and WSL quota scopes, the search budget for
  counts, and the background refresh queue of SCM-08 are later work. Until then, a lookup is still asked for by the
  client, and the 45-second answer cache of 0186 is the only spacing between them.
- The pause is per service process, not per bucket; a search-only or GraphQL-only refusal pauses every lookup for its
  fallback minute.
