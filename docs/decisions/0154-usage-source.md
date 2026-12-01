# 0154: Agent account usage from local logs

Status: accepted, 2026-11-26. Covers ACC-09 (Claude usage and limits), ACC-10 (Codex usage and limits) and ACC-15
(usage refresh cadence and caching) in `docs/inventory/coverage.md`, on top of the accounts of 0059 and the settings of
0070.

## Context

The desktop rail rings drew sample data: the service had no usage source and no cadence. Each agent account already has
its own vendor config folder (`CLAUDE_CONFIG_DIR` or `CODEX_HOME`), and the vendor CLIs write their session logs there.
Codex records the rate limits the vendor reported with each token count. Claude Code records each reply's token counts
but no limit. Reading usage from the vendor over the network needs the account's credential, and the service has no API
that hands a credential out yet.

## Decision

- **One switch.** Superseded by the owner ruling of 2026-11-28 (see the amendment below): usage was turned on for the
  host by one core boolean setting, off by default, and answered `collection: "off"` while it was off.
- **Local data only.** A reading comes from the vendor CLI's logs under the account's folder, found through
  `paths::valid_account_home` for the ids the store lists. Only files that hold no secrets are read, and only their
  numbers are kept: never `.credentials.json`, `.claude.json`, `auth.json` or `config.toml`. Walks do not follow links
  and stop at fixed bounds (8 days back, 400 newest files, lines up to 1 MiB).
  - Claude: `projects/*/*.jsonl`. Each reply's tokens (input, output, cache creation and cache read) are counted once per
    message and request id. The session window opens at the hour of the first reply after the last one closed and lasts
    five hours; the weekly window is the last seven days. The percent is unknown, except that a reply saying the limit
    was reached marks the window `limited` at 100% until its reset.
  - Codex: `sessions/YYYY/MM/DD/rollout-*.jsonl`. The newest `token_count` record with `rate_limits` wins. A window of
    up to a day is the session limit, a longer one the weekly limit. Once a recorded reset has passed, its percent is
    unknown, not zero and not the old figure.
- **Source seam.** `usage::UsageSource` is one way to read a vendor; `usage::sources(kind)` lists a kind's sources in the
  order they are tried, and the first with a reading wins. The local logs are the last source of each kind, so a vendor
  endpoint added before them falls back to them. Readings carry the source name (`local_logs`).
- **Cadence and cache.** The service keeps one reading per account in memory. A refresher reads each account when it is
  due: every 60 seconds after a good read, and after failed reads waits that double up to 15 minutes. One fetch per
  account runs at a time; a fetch within 5 seconds of the last answers the cache. Reads never fetch: an account not read
  yet answers `pending` and wakes the refresher. An error state carries no figures of its own: the last good windows
  show with it only within the ACC-15 limit (amended by A103 below).
- **Wire.** Capability `usage/1`: `usage.list` (read, from the cache) and `usage.refresh` (read, one coalesced fetch then
  the list), both taking an optional `kind` and `account`, and the topic `usage.changed` with id `<kind>/<account>`,
  published when what a reader shows changes. All fields beyond the new types are optional, so the change is additive.
- **Each host for itself.** The host that runs the agent reads its accounts and answers for itself only. A client reads a
  paired host through the existing host link (`massorca --host NAME usage`); the service opens no connection to another
  host. Aggregating hosts is the desktop hub's job over its live hosts.
- **CLI.** `massorca usage [--kind] [--account] [--refresh]`, with the global `--host` and `--json`.

## Consequences

- Claude windows show tokens, not a percent, until a vendor source exists.
- A reading is as fresh as the vendor's last log line; `observed_at_ms` says when that was.
- The cache lives in memory: a restart starts with `pending` readings.

## Remaining

- A stacked follow-up adds vendor endpoint sources, through the agents session's
  `Agents::with_account_credential` (closure-only access to the zeroized secret). Its rules: the credential goes only to
  that vendor's official endpoint over TLS; results are cached with backoff and respect the vendor's rate limits; nothing
  is sent anywhere else and each host queries only its own accounts; no query runs for a signed-out account; tests use a
  fake vendor endpoint.
- A byte budget per refresh: the walks bound files and line length, not the total bytes one refresh reads across an
  account's logs.

## Amendment 2026-11-28 (owner ruling)

> "usage is always on for every active agent account; the global usage switch (off by default) is removed."
>
> What stays: "the account credential is lent only through with_account_credential, only to the vendor's official
> endpoint, ignoring any endpoint override, never logged or stored."
>
> What changes: "no setting gates the query. Keep the cost bounded instead (cache, a sane refresh interval, backoff on
> errors, no query for an account that is signed out)."

- **The switch is removed.** The core setting `usage.enabled` is gone: it is no longer declared, `config.set` refuses it
  as an unknown key, the protocol constant `SETTING_ENABLED` is gone, and the CLI no longer suggests turning it on.
  Every active agent account of a kind with a usage reader is read on every host.
- **The wire stays compatible.** `UsageList.collection` stays, because older clients read it; a current host always
  answers `on`. `off` and `unknown` stay in the enum for older hosts. `usage.changed` now fires when a reading changes
  or an account is gone.
- **Signed out.** A new state `signed_out` is an active account whose vendor sign-in is missing: its stored account
  state is `needs_sign_in` or `not_set_up`. It is never read, carries no figures and no fetch times, and is read again
  once the account is signed in. An older client decodes it as `unknown`.
- **What bounds the cost now.** The in-memory cache, which reads always answer; one read a minute per account after a
  good read; after a failed read a wait that doubles up to 15 minutes, which `usage.refresh` keeps to as well; one fetch
  per account at a time and none within 5 seconds of the last; and no read of a signed-out account.
- **An unknown account is refused.** `usage.list` or `usage.refresh` for an account id the host does not know answers
  `request.invalid_params`, never an empty or `off` answer.

## Amendment 2026-11-30: `refreshing`, and `signed_out` after a refused sign-in

A new state `refreshing` is an account whose sign-in expired, or was refused with HTTP 401, while a live session of it
runs: that session refreshes it, the last good windows are kept as an error keeps them (A103), and it is read again on
the next cycle. A client that does not know it reads it as `unknown`. `signed_out` is also the state of a signed-in
account whose sign-in the endpoint still refuses after its own CLI ran to refresh it (0056, amendment of 2026-11-30);
the account's own state does not change.

## Amendment 2026-11-29: usage popover fields

- **Plan and reset credits.** A reading carries `plan` (the vendor's name for the subscription plan) and
  `reset_credits_available` (the reset credits Codex lets the account spend). Both are absent when the vendor does not
  report them; zero is an answer.
- **Named and monthly windows.** A window carries `name` for the model or pool it belongs to, such as `Fable`; a window
  without a name is the account's own window of its kind. The `monthly` kind is a 30-day window.
- **Extra usage.** `extra_usage` gives the ISO 4217 `currency`, the `exponent` of its decimal places, the amount spent as
  `spent_minor`, the spend limit as `limit_minor` and the remaining prepaid balance as `balance_minor`, all in minor
  units. No money is carried as a float.
- **Percent above 100.** `used_percent` is not clamped on the wire. A value above 100 is usage past the limit, and the
  client decides how to draw it.

## Amendment 2026-11-29: a failed read keeps the last good windows (A103)

Design ruling A103 (`docs/design/agreements.md`) settles what a failed read shows: the last good windows stay, with the
time they were read, but only within the ACC-15 cache limit. The Decision's cache rule above is amended to match.

- **Kept within the limit.** An `error` reading keeps the windows of the last `ok` reading for 30 minutes after that
  read. Windows that show the limit reached (`limited`) are kept for 24 hours, as ACC-15 keeps rate-limited data. The
  limit is "no older than": a read exactly at the limit is still kept. Past the limit the windows and the fields that
  came with them (plan, reset credits, extra usage, observed time) are dropped and the answer is the error alone.
- **Rate-limited means `limited`.** A kept reading is rate-limited when one of its windows is `limited`, the flag each
  reader already sets: a limit notice in Claude's logs, or a Codex window at 100 percent or more. No failed read is
  classed by its error text: a failed read is a file error, and its reason never carries file contents.
- **When the time is known.** `windows_read_at_ms` is when the shown windows were read. It is set on an `ok` reading
  and on an `error` that still shows kept windows; it is absent otherwise. A read with no records keeps nothing, so an
  error after it shows nothing.
- **Limit enforced at read and at refresh.** A served answer never carries windows past their limit. The refresher
  drops them on its tick and announces the drop with `usage.changed`, so a reader is told within one tick.
- **Memory only.** The kept reading lives in the service's memory, per account, and is never written to disk. It is
  dropped when the account is removed: the account change wakes the refresher, which drops the readings of accounts
  that are gone. Signing out removes the account through the same path.
- **Wire.** `windows_read_at_ms` (optional, absent when unset) is the only new field. `windows` is empty unless `state`
  is `ok`, or `error` with kept windows. `fetched_at_ms` stays the last attempt.

## Amendment 2026-11-29: the official endpoint is the first source

The follow-up listed under Remaining is built. A signed-in `claude` or `codex` account is read from its vendor's
official usage endpoint first, with its own credential; the local logs stay as the fallback. No method, command or
capability is added.

- **Where it runs.** The server's usage feature, on the same fetch slot as the log read, so the cache, the one-minute
  interval, the doubling backoff, the 5-second refresh gap and the signed-out skip apply unchanged. The endpoint read is
  not a `usage::UsageSource` in core-agents: it needs `Agents::with_account_credential` (decision 0176) and its own
  failure rule. The request runs on a blocking thread.
- **Requests.**
  - Claude: `GET https://api.anthropic.com/api/oauth/usage` with `Authorization: Bearer <token>`,
    `anthropic-beta: oauth-2025-04-20` and `User-Agent: claude-code/2.1.0`.
  - Codex: `GET https://chatgpt.com/backend-api/wham/usage` with `Authorization: Bearer <token>`,
    `ChatGPT-Account-Id` only when the credential has an account id, and `User-Agent: codex-cli`.
  - No other host. ureq with no proxy (proxy variables are never read), no redirect followed, a 10-second limit and an
    answer of at most 1 MiB.
- **Mapping.**
  - Claude: `five_hour` is the unnamed session window (300 minutes) and `seven_day` the unnamed weekly one (10080
    minutes). The weekly window named `Fable` comes from a `limits[]` item of kind `weekly_scoped` for the Fable model,
    else `fable_weekly`, `fable_seven_day` or `seven_day_fable`. The percent is `utilization`, else `used_percentage`.
    `resets_at` is ISO or epoch (above 1e10 milliseconds, else seconds). Extra usage is `spend` (`used`, `limit` or
    `cap.money`, `balance`), else the legacy `extra_usage` (`monthly_limit`, `used_credits`). An answer with none of
    these windows is refused as a failure, so it never replaces a kept reading.
  - Codex: `plan_type` is required and is the `plan`; a plan over 64 characters is dropped. `rate_limit.primary_window`
    and `secondary_window` are classed by `ceil(limit_window_seconds / 60)`: within a minute of 300 is the session, of
    10080 the week. A window of any other length, or without one, is dropped and not shown.
    `rate_limit_reset_credits.available_count` is `reset_credits_available`.
  - A percent is never clamped, and 100 or more marks the window `limited`. A window the vendor gave without a percent
    has `used_percent` absent.
- **Wire.** `source` gains `official_api`. An older client reads it as `unknown`.
- **The failure rule.** A failed endpoint read is a network error, a non-2xx answer, a 3xx, a 429, an answer that is not
  the documented shape, or a credential that could not be lent (missing, unreadable, without a token).
  - If the last good endpoint reading is still within its A103 limit, it is kept, with `state: error` and `error` set.
  - Otherwise the local logs are read and shown with `source: local_logs`, `state: error` and `error` set.
  - Either way the failure counts toward the backoff.
  - `error` is a short fixed reason. It never holds the token, the account id, the answer's body or the HTTP client's
    error text.
  - For the popover: `error` set means the read failed. `ok` with `used_percent` absent means the vendor did not report
    a percent.
- **Test builds.** In a build with core-agents test hooks, only a kind pointed at a fake loopback origin is ever sent
  anywhere; any other kind reads its logs as before. No test reaches a real vendor host, though the refresher runs in
  every service test.
- **Consequence.** Claude windows now show a percent when the endpoint answers. A `Retry-After` on a 429 is not read
  yet: the 429 backs off as any other failure.

## Amendment 2026-11-30: host-level rows

A kind with no account reads its usage on the host as one row under the reserved account id `host`; see 0158.

## Amendment 2026-12-01: shape-only debug lines

To find out why a window is missing from a real answer, each read logs at debug (`MASSORCA_LOG=massorca_server::features::usage=debug`) and never a value: whether `five_hour`/`seven_day` (Claude) or `primary_window`/`secondary_window` (Codex) is absent, null, an object or other; the names of the top-level keys the mapping did not use, matching `[A-Za-z0-9_]{1,40}`, at most 20 then a count; a Codex window left out by its length, by its minutes only; and the path that resolved the read (`valid`, `live_session_wait`, `delegated_refresh` with how its run ended, `endpoint_refused`, `other_failure`, `no_endpoint`). The key names are the filter the Gentle Shell read already used.
