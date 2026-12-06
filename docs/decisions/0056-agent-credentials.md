# 0056: Agent credentials per profile

Status: accepted, 2026-11-21.

## Context

Agents authenticate with files in their own home directory (Claude's
config directory, `CODEX_HOME`, `PI_CODING_AGENT_DIR` for Gentle Shell),
each of which an environment variable can redirect
(`docs/inventory/accounts-and-usage.md`). The working rules say the owner's
agent credentials are copied into a clean profile of this project so their
own profile stays untouched, and credentials never leave the machine: not
in the repository, logs, fixtures or on the VPS. Claude refresh tokens are
single use, so a login copied to two places will fail in one of them.

## Decision

- **A credential home per profile and kind**:
  `<profile>/agents/homes/<kind>/`. When it exists, every run of that kind
  in that profile gets the kind's home variable (`CLAUDE_CONFIG_DIR`,
  `CODEX_HOME`, `PI_CODING_AGENT_DIR`, from the declaration) pointing at it.
  When it does not exist, nothing is set and the agent uses its usual home:
  MassOrca never invents an empty home that would look like a logged-out
  agent.
- **Stripped variables.** When a profile home is used, the declaration's
  `strip_env` names (for Claude: `ANTHROPIC_API_KEY`,
  `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`; for Codex:
  `OPENAI_API_KEY`) are removed from the inherited environment, so a stray
  key in the service's environment cannot override the profile's login.
  A caller's explicit `env` on start still wins.
- **Import: `massorca agent credentials import <kind> --from <dir>`.** The
  service copies, from a directory the person names, only the files the
  kind declares (`credentials.files`; Claude: `.credentials.json`,
  `.claude.json`; Codex: `auth.json`, `config.toml`). Rules:
  - only regular files; symbolic links, directories and missing names are
    reported and skipped (a missing required file fails the import);
  - at most 1 MiB per file;
  - each file is written to a temporary name and renamed into place;
    on Unix the home is `0700` and files `0600`; on Windows they inherit the
    profile directory's owner-only access (0004);
  - *Amended 2026-11-21:* 0004 does not make the profile directory
    owner-only on Windows (it keeps its inherited access); the home gets its
    own protected DACL (owner and SYSTEM, inherited by its files) before any
    file is written;
  - the result lists file names and sizes only, never contents; nothing
    about the files is logged beyond names and sizes;
  - an existing home is replaced only with `--replace`.
  A kind with no declared files refuses import with
  `agent.credentials_unsupported`.
- **`credentials show <kind>`** says whether the home exists and which
  declared files are present, with sizes and modification times.
  **`credentials remove <kind>`** deletes the home.
- **Import copies, it does not move.** The single-use refresh token rule
  means the person should stop using the source login after importing;
  the command's text output says so. MassOrca never refreshes a token
  itself. *Amended 2026-11-30:* an expired sign-in is refreshed for usage
  by the account's own CLI (see the amendment below); otherwise the first
  agent run shows whether a login works.
- **No credential ever in test data.** Tests use the fake agent with a fake
  token file; the real import of the owner's credentials is done by hand by
  the orchestrator, outside any test.

## Alternatives

- **Point agents at the owner's real homes.** Their own profile would not
  stay untouched, and two programs would rotate the same tokens.
- **Copy the whole agent home.** It carries history, caches and project
  data the profile does not need, and makes "what was copied" unclear.
- **Encrypt the copies.** The agent reads them as plain files from the home
  directory; encryption at rest would need the agent's cooperation.
  Restrictive permissions are what the agents' own homes use.

## Consequences

- An independent security review should look at import (path handling,
  symlinks, permissions on Windows), at the environment stripping, and at
  the hook token before M3 uses real credentials.
- Antigravity has no declared home or files yet; its credentials stay in its
  usual place until they are traced.

## Amendment 2026-11-30: delegated refresh for usage

The usage reader (0154) must keep working without the owner's intervention
when an account's access token expires, as it did in pv96. MassOrca still
never refreshes a token itself: POSTing the refresh token stays rejected,
and 0176 stands (the refresh token never leaves core-agents).

- **Expiry first.** The token's expiry is read beside it in core-agents
  (`claudeAiOauth.expiresAt` in milliseconds for `claude`; the `exp` claim
  of the access token's JWT, read without verifying it, for `codex`) and
  leaves only as a time. An expired token is not sent. A missing expiry is
  unknown, and the token is sent: the vendor's answer decides.
- **A live session refreshes it.** When the token expired, or the endpoint
  answered HTTP 401, and a live session of the account runs, its CLI
  rotates the credential itself. Usage waits: state `refreshing`, the last
  good windows kept as an error keeps them (A103), and it reads again on
  its next cycle.
- **Otherwise, the account's own CLI.** With no live session, the kind's
  declared `usage_refresh` runs once, a built-in kind's only: its program,
  hidden (a pseudo-terminal no client lists, or a pipe), with the kind's
  home variable set to the account's own MassOrca home, never the person's
  own vendor folders, in a trusted empty folder inside that home, with the
  stripped variables of an account command and no base-URL or
  `NODE_OPTIONS` override. In a terminal it is handed the vendor's usage
  command (`/usage` for Claude Code) only once its input prompt shows;
  Codex's app-server gets `account/rateLimits/read` over a pipe. Never a
  login. It is stopped, its whole process tree, when the credential file
  changes, when it exits, or at its time limit (25 s), whatever happens,
  and the account is busy meanwhile: no removal or sign-in again takes it.
  A session launch on it always wins: it waits for the refresh, up to the
  refresh's own bound, then stops it and starts; the launched CLI rotates
  its own credential, and usage reads again later. A run whose CLI never
  showed its prompt is an error that says so, not a refusal. It may also
  write the CLI's own state in that home
  (`.claude.json` counters, history). The credential is then read again;
  a rotated token is sent once more, and an unchanged one is the token the
  endpoint already refused, so it is not sent again.
- **At most once per token.** The service keeps, in memory and per account,
  a keyed hash of the token it ran for (`Fingerprint`, its keys random per
  run of the service) and of a token the endpoint refused; a refused or
  expired token is never sent again and never earns a second run. A good
  read clears both. A run that cannot start is an `error` under the usual
  backoff.
- **Signed out only after a completed run.** When a run completed and the
  endpoint still refuses the sign-in, usage reads `signed_out`, so the
  popover offers a sign-in. A 401 or 403 from the usage endpoint never
  changes `agent_accounts.state`: the account's state stays the account
  check's (0059).
- **Cost.** One short start of the vendor CLI per expired token. `/usage` is
  a local slash command of Claude Code that shows the plan's limits; it
  sends no prompt, so no model turn runs (pv96 parses the panel it draws).
  Codex's app-server answers `account/rateLimits/read` from the backend, no
  turn either. Neither claim was checked against the real CLIs here: tests
  use a fake vendor command only.

## Amendment 2026-12-01: how a kind signs in

The desktop could not tell a kind that signs in with its own configuration
(nothing for MassOrca to add) from a kind that has accounts in the product
that MassOrca has not built yet: both reported `credentials.supported: false`.
A kind now declares how it signs in, with a top-level `sign_in` in its
declaration (beside `accounts`):

- `accounts`: the account flow MassOrca runs, as Claude and Codex (Codex has
  no `accounts.login`; its accounts are imported credential files).
- `own`: the kind signs in with its own configuration, as Gentle Shell.
- `host` (design ruling A123): the kind's single account is the one its own
  CLI is signed in with on this host. It is shown read-only, as Antigravity
  declares it. Its `credentials.supported` stays `false`.
- `accounts_planned`: the product has accounts that MassOrca has not built.
  No bundled kind declares it now; it stays a valid value.

- **Refused.** `accounts` needs credential files (`credentials.files`).
  `own`, `host` and `accounts_planned` are refused beside an account login
  (`accounts.login`). Any other value is refused.
- **Absent** means: `accounts` when the kind has credential files, else no
  value. An older peer sends none; a client derives the value the same way.
- **Unknown values** from a newer peer decode as `unknown`. A client treats
  `unknown` like `own`: it shows the kind's own sign-in card and never offers
  Add or Remove.
- **Wire.** `agent.kinds` shows the value as `credentials.sign_in`. A peer
  that predates it sends none, and a client reads `accounts` when
  `credentials.supported` is set, else no value.
