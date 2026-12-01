# 0159: Antigravity native identity

Status: accepted, partial, 2026-11-30. Antigravity accounts phase 1. Builds on 0059 (accounts) and 0158 (host-level
usage), whose reserved row id `host` becomes the id of Antigravity's single account.

## Context

Antigravity's `agy` signs in on its own and keeps the Google credential in the OS keyring, or in a file where it cannot
use one. MassOrca had no account for it, so the accounts list was empty and a session could not say whom it ran as.
Phase 1 shows that sign-in, read-only, as the kind's single account. It never signs in, signs out or refreshes for agy.

## Decision

- **Where it is read.** Under the user's home (the service's own, `sources::service_home`, the same source account
  import and folder trust use):
  - Windows: `CredReadW` for the Generic Credential `gemini:antigravity` (`CRED_TYPE_GENERIC`, flags 0), whose blob is
    the raw UTF-8 value. The blob is copied, the system's copy zeroed and freed with `CredFree`. Then the file below.
  - macOS: `/usr/bin/security find-generic-password -s gemini -a antigravity -w`, through the capped runner with a
    5-second limit; exit 44 means no item. Never `add-` or `delete-`. Then the file.
  - Everywhere, and as the fallback: `<home>/.gemini/antigravity-cli/antigravity-oauth-token`. The marker
    `<home>/.gemini/antigravity-cli/cache/antigravity-keyring-unavailable` means agy could not use the keyring: the OS
    store is skipped and only the file is read.
  - Linux and other hosts: the file only. With no file and no marker the answer is `unsupported`, never signed out: agy
    may be using the Secret Service, which phase 1 does not read.
- **Accepted shapes.** At most 64 KiB, UTF-8, one of: raw JSON; `go-keyring-base64:<standard base64>`;
  `go-keyring-encoded:<hex>`. The JSON needs `auth_method` (a string) and `token.access_token` (a string, checked only for
  presence). The identity is the `email` claim of `id_token` (top level or under `token`; a JWT whose payload is decoded,
  not verified), else `id_token_email` (agy 1.4.10 and later), else the JWT's `sub` and `iss` as `sub (iss)`. Anything
  else, or no identity, is `unreadable`. A store that fails (denied, timed out) is `unreadable` too.
- **Read-only and never kept.** Nothing is written to a keyring, the Credential Manager or agy's files. Every buffer that
  holds the blob or its decoded forms is zeroed when dropped; only the auth method and the identity are copied out. The
  blob is never logged, returned or stored, and parse errors are dropped since they may quote what they read. Decoded
  buffers (base64, hex, the token file) are allocated once at full size, so no reallocation leaves an unzeroed copy. A
  store read's Debug prints only its length (`Entry(<N bytes>)`). The macOS stdout pipe is read by the shared runner, so
  a copy left by its buffer growth is not zeroed: best effort there.
- **The `host` account.** `agent.accounts.list` for antigravity adds one synthetic, unstored account: id `host`
  (`HOST_ACCOUNT`), label the kind's name, `active: true`, no projects, origin `host` (`AccountOrigin::Host`, additive;
  older peers read it as `unknown`). Its state is `signed_in` with the identity, `needs_sign_in` when signed out, or
  `unknown` when unreadable or unsupported. It is read when listed, never on a timer and never in the usage sweep
  (`usage/host.rs` is unchanged). Which kinds have such a reader is one table in `antigravity_identity.rs`.
- **Read throttle.** A read identity is reused for 30 seconds per kind and home, so a loop of `agent.accounts.list`
  calls cannot become a loop of `CredReadW` calls or `security` spawns. Every answer, unreadable or unsupported
  included, expires after those 30 seconds. Concurrent listings share one read.
- **Activate and check.** `agent.accounts.activate` on `host` changes nothing and answers the account, which is always
  active. `agent.accounts.check` on `host`, or with no account named and no stored active account, reads the identity
  again past the cache and answers its state.
- **Binding.** A start that names `host` for a kind in that table uses the agent's own sign-in: no home, account `host`.
  So does a start that names no account when the project chose none and no stored account is active, so every
  Antigravity run records `host`, matching the list's `active: true`. Neither makes the kind's account history true, and a changed identity never refuses a start, so agy's own re-login
  never blocks MassOrca. For these kinds the 0059 refusal for a removed active account does not apply: an unnamed start
  uses `host`. A start that names `host` for any other kind is refused as an unknown account, as before.
- **Resume.** A run that recorded `host` has no account home: the transcript check treats it as no account and looks
  under the vendor's override variable, then the default folder under the home.
- **No removal.** Removing the `host` account is refused with `agent.credentials_unsupported`, saying the sign-in belongs
  to Antigravity and to sign out with `/logout` inside agy.
- **Test guard.** A build with test hooks never reaches the Credential Manager, the keychain or `security`: the real
  backends are not compiled into it. The OS-store step reads only a fake a test registered with
  `antigravity_identity::register_store(fake, home)` (an RAII guard that also names the fake home), and with none it
  answers no entry. The accounts list then reads agy's file only under that fake home, never the real one.

## Consequences

- An Antigravity user sees whom agy is signed in as, and sessions can name that account.
- The Windows shape is inferred from go-keyring and unverified against a real agy entry; this stays partial until a check
  on a throwaway Windows user.

## Remaining

- The Windows check above.
- Linux's Secret Service is not read.
