# 0176: Account credential access

Status: accepted, 2026-11-27. Amended by A1, 2026-11-28 (the Codex account id is lent with the token).

## Context

The usage feature shows how much of a vendor plan an account has used. The vendor serves that from an endpoint that
takes the account's own credential, so the service must read the credential file of an account (decision 0059) and
send it to the vendor. Until now no code read the contents of a credential file: import copies files, show reports
names, sizes and times, and launch only points the agent at the home. This decision adds the one place that reads the
contents, and the rules around it.

## Decision

- **API.** `Agents::with_account_credential(kind, account, url, |checked: &CheckedUrl, secret: &Secret| -> T) ->
  Result<T, CredentialAccessError>` in `massorca-core-agents` (`account_credential.rs`). It lends the account's access
  token to the closure beside the checked URL, and returns only the closure's own value. It is blocking (store and
  disk reads); an async caller runs it on a blocking thread.
- **Refusal order.** The URL is refused (`Endpoint(EndpointRefused)`, which
  includes a kind with no official origin); the kind is unknown or invalid; this crate knows no token for the kind
  (`TokenUnsupported`); the account is not one of the kind's; a link or bad file (`Refused(AgentError)`); no access
  token in the file (`TokenMissing`). The first touches neither the store nor the disk. (Until the amendment of
  2026-11-28 a refusal for a switch that was off came first.)
- **One global switch.** Removed by the owner ruling of 2026-11-28 (see the amendment below). No setting gates the
  call; the usage feature bounds how often it asks instead.
- **The same checks as showing credentials.** In order: the kind is known and valid (`declared`), the kind has an
  official vendor origin (below), the account is a row of that kind (`account_of`, `agent.account_not_found`
  otherwise), then, under the homes lock, `usable_account_home` (a valid account id, `<profile>/agents` and
  `accounts/<kind>` plain directories, the home a plain directory) and `read_capped_into` (the file a regular file,
  opened without following a link, unchanged between the check and the open, at most 1 MiB). These are the functions
  show, import and launch already use; none is re-implemented. Between those checks and the read, the directories from
  `<profile>/agents` to the home are held (`hold_account_chain`): checked again and, on Windows, pinned through the
  same `hold_plain_dir` and `PinnedDir` that `root_dir` uses for writes, so none can be renamed or swapped for a
  junction while the file is read. Elsewhere the second check and the no-follow open stand alone. A refusal carries the code showing credentials would
  give, in `CredentialAccessError::Refused(AgentError)`; its message names the file and why, never anything read. The
  homes lock is released before the closure runs, so a slow vendor call never blocks launches or imports.
- **Which file, and only the token.** The credential file is the first required file the kind declares:
  `.credentials.json` for `claude`, `auth.json` for `codex`. It must be UTF-8 text. Only its access token is lent:
  `claudeAiOauth.accessToken` for `claude`, `tokens.access_token` for `codex` (`access_token.rs`); the refresh token
  and the rest of the file never leave core-agents. The file is read exactly (`read_exact_capped`: a zeroed buffer of
  the size the opened handle reports, `read_exact`, then a one-byte read that must find the end), so no std buffer or
  stack probe holds a copy, and a file that changes size while read is refused. It is parsed in place: the token is a
  slice of the zeroed buffer, copied once into a `Zeroizing<String>`; a string with escapes, which would need an
  unescaped copy, is refused. A missing, repeated, empty or non-string token is `TokenMissing`, which names the kind
  and account, never a value; parse errors are dropped, since their messages may quote what was read. The two shapes
  come from the owner's instructions: no fixture or fake agent in the repository has either, and no real file was
  read to confirm them.
- **The secret.** `Secret` wraps a `Zeroizing<String>` holding the token: its bytes are zeroed when it drops, and so
  is the whole file buffer, which is dropped before the closure runs. `Debug` prints `[redacted]`; there is no `Display`, `Serialize` or `Clone` (compile-fail doc tests hold
  this). The value is never logged, never put in an argument list or a child's environment, and never put in a protocol
  type: this API has no wire method, and nothing returns the value over the wire.
- **Official endpoint only.** `vendor_endpoint::official_origin(kind)` names the one https origin a kind's credential
  may go to: `https://api.anthropic.com` for `claude`, `https://chatgpt.com` for `codex`, none for any other kind. The
  table is code, not kind data, so a kind declared in a profile or a package never names where a credential goes. A
  kind with no origin is refused before anything is read. `with_account_credential` itself calls `vendor_endpoint::check_url(kind, url)` before anything else, and
  a refused URL never reaches the store or the home. The check returns a `CheckedUrl`, which only the check can make,
  and the closure receives it beside the secret. The scheme must be https and the origin
  (host and port, the default port allowed written or not) exactly the official one. Its parse is strict on purpose, so
  it never reads a host other than the one an HTTP client would connect to: non-ASCII, a user part (`@`), a backslash,
  a percent sign, an IPv6 literal, a trailing dot, an empty or zero port are refused, not interpreted. A refusal never
  repeats the URL.
- **Standing overrides never apply.** The origin comes from the code table only: the credential path never consults
  standing kind settings (AG-11), a `*_BASE_URL` variable such as `ANTHROPIC_BASE_URL`, or proxy variables. Those
  reach agent runs only; a test runs `check_url` with `ANTHROPIC_BASE_URL` set to a loopback origin and sees it refused.
- **Redirects and proxies.** No HTTP client crate (reqwest, ureq) is a workspace dependency, so no client helper is
  added here. `CheckedUrl`'s documentation requires the caller to build its client with redirects disabled, https
  only and proxy variables ignored (`reqwest`'s `.no_proxy()` or the like), and to treat a 3xx answer as a failure: a
  followed redirect or a proxy would carry the token where the check never looked. When a client crate is added, a
  helper that builds such a client belongs next to `CheckedUrl`.
- **Fake endpoints in tests.** `vendor_endpoint::test_hooks::override_origin(kind, origin)` gives a kind a fake origin
  while its guard lives. It is compiled only under `cfg(test)` and the existing `test-hooks` feature, which
  `tests/test_hooks_gate.rs` already forbids outside dev-dependencies, and it accepts only a loopback origin
  (`127.0.0.1` or `localhost`, no path). Reason: `cfg(test)` alone would not reach the usage feature's tests in another
  crate, and an environment variable would be one more input a release build reads. Even a leaked override cannot send
  a credential off the machine.

## Consequences

- `AgentsConfig` gained a gate field, removed again by the amendment of 2026-11-28. Both changes break literals of
  `AgentsConfig`: the server's and the core-agents test service's are updated.
- Tests use temporary profiles, fake credential files and loopback origins only; no test reads a real vendor home or
  calls a vendor.
- The usage feature owns the request itself: it sends to the `CheckedUrl` over TLS with redirects and proxies off,
  and maps `CredentialAccessError` onto its own wire codes. A new vendor is one line in each of the origin and token
  tables, with their tests. Codex's usage endpoint also needs the account id from `auth.json`; amendment A1 lends it.
- Not covered: on Unix a directory swapped between the second check and the open is not pinned; the no-follow open
  only guards the file itself. A file symlink test on Windows skips when symbolic links cannot be made, as the import
  test does.

## Amendment A1: the Codex account id (2026-11-28)

**Why.** Codex's usage call needs the account id beside the token. In openai/codex at commit
`065e18b04021008e2e7d504db8dc50275f589f73`, `GET {base}/wham/usage`
(`codex-rs/backend-client/src/client/rate_limit_resets.rs:73-76`, built at `:128-132`) sends a `ChatGPT-Account-Id`
header taken from `chatgpt_account_id` (`codex-rs/backend-client/src/client.rs:391-394`). That id is
`tokens.account_id` in the same `auth.json`.

**What changes.**

- **API.** The closure receives `&Credential` instead of `&Secret`:
  `Agents::with_account_credential(kind, account, url, |checked: &CheckedUrl, credential: &Credential| -> T)`.
  `Credential::token() -> &Secret` is the access token as before; `Credential::account_id() -> Option<&Secret>` is the
  account id. `Credential` has no `Display`, `Serialize` or `Clone`; its `Debug` shows each value as `[redacted]`.
- **Which field.** For `codex` only, `tokens.account_id` (`access_token::account_id_path`). Every other kind,
  `claude` included, gets `None`, and its file is not searched for one.
- **Read like the token.** It is parsed in place from the same zeroed buffer, after the token, and copied once into a
  zeroed `Secret`; the buffer is still dropped before the closure runs.
- **Optional.** A missing key or a JSON `null` gives `None` and the call is not refused, because the header is
  optional upstream. Any other value that is not a plain non-empty string (a string with escapes, an empty string,
  another type, a repeated key) is refused with `CredentialAccessError::AccountIdInvalid { kind, account }`, which
  names the kind and account, never a value; parse errors are dropped, as for the token.
- **Its only use.** The `ChatGPT-Account-Id` header of the request to the `CheckedUrl` it was lent with. Like the
  token, it is never logged, never put in an argument list or a child's environment, and never returned over the wire.

**Consequences.** The closure's second parameter changes type, and `CredentialAccessError` gains a variant. Nothing
outside core-agents calls the API yet, so no caller changes. `Credential` is re-exported from the crate root.

## Amendment 2026-11-28 (owner ruling)

> "usage is always on for every active agent account; the global usage switch (off by default) is removed."
>
> What stays: "the account credential is lent only through with_account_credential, only to the vendor's official
> endpoint, ignoring any endpoint override, never logged or stored."
>
> What changes: "no setting gates the query. Keep the cost bounded instead (cache, a sane refresh interval, backoff on
> errors, no query for an account that is signed out)."

**What changes.**

- **The switch is removed.** `AgentsConfig.usage_gate`, the `UsageGate` type, the `USAGE_ENABLED_SETTING` constant and
  the `CredentialAccessError::UsageDisabled` refusal are gone; the server no longer reads the `usage.enabled` setting,
  which is no longer declared. No setting gates `Agents::with_account_credential`.
- **What stays.** `with_account_credential` is still the only way an account credential leaves core-agents. Every other
  refusal is unchanged and in the same order: the URL off the kind's official origin (endpoint overrides are ignored),
  an unknown or invalid kind, a kind whose token is not known, an account that is not the kind's, a linked or bad file,
  no token, an unusable Codex account id. The secret is still never logged, stored or put on the wire.
- **What bounds the cost.** The usage feature (decision 0154, amendment of 2026-11-28): the cache, one read a minute per
  account, a doubling backoff after a failed read, and no query for an account that is signed out.

**Consequences.** Breaks literals of `AgentsConfig`: the gate field is gone from the server's and the core-agents test
service's literals.

## Amendment 2026-11-29: the first production caller

`with_account_credential` now has its first production caller: the server's usage feature, which reads the official
usage endpoint of a signed-in `claude` or `codex` account before its local logs (decision 0154, amendment of
2026-11-29).

- **Hosts and headers.** The only URLs it asks for are `https://api.anthropic.com/api/oauth/usage` and
  `https://chatgpt.com/backend-api/wham/usage`. The token goes in `Authorization: Bearer`. The Codex account id goes in
  `ChatGPT-Account-Id`, only when present. Claude's request adds `anthropic-beta: oauth-2025-04-20`; each sends its
  vendor CLI's `User-Agent`.
- **The request.** It goes to the `CheckedUrl` the closure is handed, and to nothing else. It uses ureq over rustls
  with `.proxy(None)`, `max_redirects(0)` and `http_status_as_error(false)`, so a 3xx comes back as a failure and is
  never followed. It has a 10-second limit and reads at most 1 MiB of the answer. The header values that hold the token
  or the account id are zeroed when dropped; ureq's own copy of them, kept for the one request, is not.
- **Failures.** `CredentialAccessError` is mapped to a fixed reason per variant, and a failed request to a fixed reason
  with at most its HTTP status. Neither carries a value, a path, an account id or the answer's body. Then the 0154
  failure rule applies: the last endpoint reading is kept within its limit, else the local logs are shown with the
  error.
- **Test builds.** `vendor_endpoint::reachable_origin(kind)` is the origin a request may actually connect to, and
  `CheckedUrl::reachable()` is asked right before connecting. In a normal build that origin is the official one. In a
  build with test hooks (this crate's unit tests, or the `test-hooks` feature, which only dev-dependencies enable) it
  is the overridden loopback origin only, and `None` for a kind with no override. The usage refresher runs in every
  server service test, so this keeps every test build off the real vendor hosts. The server's dev-dependencies enable
  `test-hooks` for its own tests. An override is one global per kind, so the server's tests that set one, and its usage
  tests, run one at a time behind a lock.

## Amendment 2026-11-30: expiry, and no refresh by MassOrca

`Credential` also carries the token's expiry (`expires_at_ms`, `expired(now)`) and a `Fingerprint`: a keyed hash of the
token, its keys random per run of the service, so usage can tell a rotated token from a refused one without keeping
it. Neither is the token. The refresh token still never leaves core-agents, and MassOrca still never sends it: an
expired sign-in is refreshed by the account's own CLI (0056, amendment of 2026-11-30).

## Amendment 2026-11-30: a key lent from the person's usual home (Gentle Shell)

Gentle Shell has no MassOrca account: it runs with the person's own configuration. Its usage (0158, amendment for Gentle
Shell) is the first reader that lends a key from the person's usual home rather than from an account's home.

- **Where.** `Agents::with_usual_key(kind, url, source, |checked, key| ...)` in `core-agents/src/usual_key.rs`. Which
  kinds have such a key, and where it is, is a code table (`USUAL_KEYS`), never kind data. Its only entry is
  `gentle-shell`: `<agent home>/auth.json`, entry `nan`, an object whose `type` is absent or `api_key`, field `key`. The
  agent home is `PI_CODING_AGENT_DIR` (trimmed, a local absolute path that does not climb) when it is set, else
  `<user home>/.gentle-shell/agent`. Without a usable key there, `NAN_API_KEY` is used.
- **Usable key.** Trimmed, not empty, no CR or LF, and not starting with `!`. Gentle Shell runs a `!` value as a shell
  command; MassOrca never runs it, and treats it as no key.
- **Order.** `check_url` against the origin table first (`gentle-shell` is `https://cloud-api.nan.builders`); then
  the kind must have a usual key and be declared on this host; only then is the file read. A refused URL reads nothing.
- **Read only, at lend time.** The file is read through `credentials::read_exact_capped` (a regular file, no final link
  followed, at most 1 MiB, into a zeroed buffer) each time the key is lent. MassOrca never edits `auth.json`, and never
  writes, logs or stores the key, or puts it on the wire. It is a `Secret` lent only to that origin, beside a
  `Fingerprint` so a refused key is not sent again until it changes.
- **Injected environment.** The variables and the user home come from a `KeySource`. Only `KeySource::process()` reads
  this process's environment and home, and in a build with test hooks it is empty, so no test reads a real home or a
  real key.
- **Remote hosts.** The key is read on the host that runs the agent, by that host's service. A remote host's service
  environment may lack the `NAN_API_KEY` the person's own shell has, and it reads that host's `auth.json`, not the
  client's.
