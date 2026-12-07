# 0099: Claude account state file

Status: accepted, 2026-11-24.

## Context

A launch on an account home sets the kind's home variable (decision 0059). For Claude that is `CLAUDE_CONFIG_DIR`, and
with it set Claude Code reads both `.credentials.json` and its own global state `.claude.json` from that folder.

- When `.claude.json` is missing, or lacks `hasCompletedOnboarding`, a session opens Claude Code's first-run setup,
  which ends in a browser sign-in.
- The account check, `auth status`, judges only the credentials. It reports the account as signed in, so the account
  list says "Signed in" while the session asks for a sign-in.
- The person's own `.claude.json` is often over 1 MiB, mostly project history. The import of decision 0097 skips it as
  an unusable optional file, so imported accounts had no state file at all.
- The previous product (pv96) solved this by merging each profile's `.claude.json`: it set
  `hasCompletedOnboarding: true` and shared only selected keys, never the whole file.

## Decision

- A kind's `credentials` may declare a `state` rule:
  `{ file, keep: [keys], set: { key: value }, max_source_bytes }`.
  - `file` must be a declared credential file. `keep` and `set` name plain top-level keys, each once and in only one
    of them. `max_source_bytes` defaults to 1 MiB and must be between 1 byte and 64 MiB. The kind's problems list each
    breach.
- The built-in `claude` declares `.claude.json`, keeping `oauthAccount`, `theme` and `mcpServers`, setting
  `hasCompletedOnboarding` to `true`, with a 16 MiB source cap. The file stays optional. No other kind declares a rule.
- Import builds the state file and never copies it raw, from a folder or from detected sources.
  - The source is read with the import's checks (no link, a regular file, the same file throughout) and with
    `max_source_bytes` as its cap.
  - Only the `keep` keys present in it are written, then the `set` keys. Project history and every other key stay
    behind.
  - A missing source gives a file with the `set` keys only.
  - A source that is not a JSON object, or over its cap, refuses the import when the file is required. When it is
    optional, the file gets the `set` keys only, and the import says why in its `reason`.
  - `agent.accounts.import_candidates` judges the state file against its own cap, not 1 MiB.
- Before every account check and every launch on an account home, the service repairs the state file under the homes
  gate.
  - A missing file is created with the `set` keys. A file whose `set` keys are absent or differ gets them merged in;
    every other key is kept. A file that already holds them is not written.
  - The write goes to a new owner-only sibling, renamed over the file. A link or anything but a regular file is never
    followed or written through.
  - A file that cannot be repaired (not a JSON object, over its cap, a link) is left as it is. The check reports
    `needs_sign_in`, and a launch is refused with `agent.credentials_invalid` naming the file, so the check and the
    session never disagree.

## Consequences

- Imported Claude accounts open a session without the first-run setup, and accounts imported before this decision are
  repaired at their next check or launch, without a new import.
- Only the three kept keys travel from the person's own state into an account home. Project history, per-project
  settings and other state do not.
- The repair may rewrite a state file while a session of the same account writes it too. It only writes when a `set`
  key is missing or differs, so this happens at most once per change.
- Folder trust prompts, which Claude Code keeps per project in the same file, were out of scope here; the amendment
  of 2026-11-28 below records them at session start.
- A kind declaration gains an optional field. A peer that predates it refuses a declaration that uses it, since
  declarations deny unknown fields.

## Notes

- A merge rewrites the file: its keys come out sorted and it is reformatted, duplicate keys collapse to one, and an
  integer outside the 64-bit range becomes a float. A file that already holds the `set` keys is never rewritten.
- A source state file that is a link (as dotfile managers make) is not followed: the import builds the file from the
  `set` keys alone and says so.
- Only a lasting reason (a link, not a regular file, too large, not a JSON object) makes the check report that the
  account needs a sign-in. A passing one, such as a rename another process blocked for a moment, reports the state as
  unknown and the next check tries again.

## Amendment 2026-11-28: the session's folder is trusted at its start

The owner decided that a session should not stop at the vendor's folder trust prompt: "YES, pre-trust the session's
folder."

### What is written, and where

When a session starts on an account home, the service records the session's workspace folder as trusted in that
vendor's own store in that home, under the homes gate, before the program starts. The store follows the kind's home
variable:

| Kind's home variable | File in the account home | What is set |
| --- | --- | --- |
| `CLAUDE_CONFIG_DIR` | `.claude.json` | `projects["<folder>"].hasTrustDialogAccepted = true` |
| `CODEX_HOME` | `config.toml` | `[projects."<folder>"]` with `trust_level = "trusted"` |

- Claude Code keys the folder as its working directory is spelled, with forward slashes on Windows. Its documentation
  names this key and file for trusting a folder by hand (code.claude.com, Configure permissions).
- Codex keys the folder by its canonical path, lower-cased on Windows, as its own `project_trust_key` does, and writes
  an explicit table as its own trust edit does (openai/codex, `codex-rs/config/src/loader`, `codex-rs/core/src/config`).
- The session shows the note "Folder trusted for <agent>", with the kind's display name, while its first run lasts.
  When the trust is not recorded, the note says why ("Folder not trusted for <agent>: <reason>") and the session starts
  anyway; the vendor may then ask. A session with no MassOrca account home of Claude, Codex or Antigravity shows
  "Folder not trusted for <agent>: no MassOrca account home".

### Limits

- Only the exact folder the session runs in. A folder that is the person's home, the account home, or a folder above
  either is refused, and so are a path that is not absolute, a filesystem root, and on Windows a UNC path or one still
  spelled with a `\\?\` or `\\.\` prefix, so a share or an alias cannot reach a home by another name.
- Only at a session's start, forks and delegated children included. A resume writes nothing.
- Only an account home MassOrca keeps, as the orchestrator ruled on 2026-11-29: "Write trust only into MassOrca
  account homes; never edit the owner's real vendor files (~/.claude.json, ~/.codex/config.toml, the Antigravity
  settings)." A session that runs on the vendor's usual home (a kind with no account) writes nothing, since that home
  is the person's own. Antigravity keeps no account home, so it is not trusted; its store (`trustedWorkspaces` in
  `~/.gemini/antigravity-cli/settings.json`) is documented, but not how it spells a folder. Whether MassOrca may also
  edit the owner's real vendor home is the owner's call, listed in `docs/design/pending-owner-review.md` (T1).
- Additive and idempotent. Every other key is kept, a store that already trusts the folder is not written, and a
  missing store is created with the folder alone. A Codex folder the person marked otherwise (`untrusted`) under any
  spelling Codex reads as the folder's (on Windows, any case) is left as it is.
- A store that is a link, not a regular file, over 64 MiB, or that does not parse is left as it is.
- The store is rewritten owner-only (mode 0600 on Unix, an owner-only inherited ACL on Windows): the write goes to an
  owner-only sibling renamed over the store, as the state file repair writes. Contents are never logged.
- Just before the rename, the store's length and modification time are checked against what was read. When either
  changed, nothing is written and the session notes "Folder not trusted for <agent>: the store changed while it was
  being updated", so another writer's update is never lost.

### Consequences of the amendment

- The Claude store is rewritten as the state file repair rewrites it (keys sorted, reformatted). The Codex store keeps
  its comments and layout: only the new table is added.
- A store that a running session of the same account writes may race this write; the check before the rename keeps
  the other write, and the write happens only when the folder is not trusted yet.
- Trusting the folder lets the vendor CLI load that folder's own hooks, MCP servers and settings without a prompt.

## Amendment 2026-12-06: real vendor homes may also be pre-trusted

The owner selected T1 option B (decision 0248): when a session starts without a MassOrca account home (Claude, Codex, or Antigravity), MassOrca may now record the exact workspace folder in the vendor's real home under `agents.trust_vendor_homes` (default `true`, per-start override `--no-trust-vendor-home`), keeping a one-time `<vendor_file>.massorca.bak` copy before the first write to an existing file. See decision 0248 for the exact stores, limits, and backup rules.
