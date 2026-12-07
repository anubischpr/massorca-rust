# 0248: Real vendor home folder trust (T1 option B)

Status: accepted, 2026-12-06. Amends decision 0099 (amendment 2026-11-28) and closes T1 in `docs/design/pending-owner-review.md`.

## Context

Under decision 0099 (amendment 2026-11-28), MassOrca pre-trusted a session's workspace folder only inside MassOrca-managed account homes. Sessions without a MassOrca account home (Claude or Codex using the vendor's usual home) and all Antigravity sessions (`sign_in: host`) received `"Folder not trusted for <agent>: no MassOrca account home"` and stopped at the vendor CLI's folder-trust prompt.

On 2026-12-06 the owner decided T1 option B (Q6): MassOrca may also pre-trust the exact workspace folder in the vendor's real home at session start, keeping a one-time `.massorca.bak` backup of an existing store before the first write, enabled by default and switchable globally and per start.

## Decision

- **D1 Stores and formats.** When a session starts without a MassOrca account home (`access.home` is absent) and real vendor home trust is enabled, MassOrca records the exact workspace folder before launching the vendor CLI:
  - **Claude Code:** `projects["<folder>"].hasTrustDialogAccepted = true` in `<CLAUDE_CONFIG_DIR>/.claude.json` if `CLAUDE_CONFIG_DIR` is set to a local absolute path, else `<user_home>/.claude.json`.
  - **Codex:** `[projects."<canonical_folder>"] trust_level = "trusted"` in `<CODEX_HOME>/config.toml` if `CODEX_HOME` is set to a local absolute path, else `<user_home>/.codex/config.toml`.
  - **Antigravity:** appends `"<realpath>"` (canonicalized local path) to `trustedWorkspaces` in `<user_home>/.gemini/antigravity-cli/settings.json`, preserving all sibling keys and existing entries (confirmed against the Electron fixture format).
- **D2 Policy switch and per-start override.**
  - Core setting `agents.trust_vendor_homes` (`bool`, default `true`) controls real vendor home writes.
  - `AgentStartParams` adds optional `trust_vendor_home: Option<bool>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`); when `None`, the setting decides (`agents.trust_vendor_homes`, and an agent run cannot force `true` over a `false` setting).
  - CLI `massorca agent start` adds `--no-trust-vendor-home`, which sends `trust_vendor_home: Some(false)` for that call (including `--chat`).
  - MassOrca account homes (`access.home` present) remain trusted regardless of `agents.trust_vendor_homes` or `--no-trust-vendor-home`.
- **D3 Safety limits and one-time backup.**
  - Same limits as decision 0099: only at session start (including forks and delegations, never on resume); only the exact local non-root folder (never a home, parent of a home, relative path, UNC, or `\\?\`/`\\.\` path); additive and idempotent; refuse symlinks, junctions/reparse points, non-regular files, directories, files over 64 MiB, or invalid JSON/TOML; atomic write via owner-only sibling rename after checking length and mtime did not change since read.
  - Missing vendor subdirectories (`.codex`, `.gemini/antigravity-cli`) are created only when a write is needed, after verifying no existing segment is a link or non-directory.
  - Before the first write to a real vendor file that already exists, MassOrca writes `<vendor_file>.massorca.bak` with owner-only permissions (`create_new`, mode `0600` on Unix) if `.massorca.bak` does not already exist; an existing `.massorca.bak` is never overwritten.
  - Any refusal, disablement, or write error never blocks starting the session: the session starts anyway with `"Folder not trusted for <agent>: <reason>"`.
  - Tests use fake temporary homes (`HOME` / `USERPROFILE` / injected `UsualHomes`); `AgentsConfig.vendor_env == None` never touches files outside the profile.

## Consequences

- Claude without an account, Codex without an account, and Antigravity sessions open without stopping on a first-time folder trust prompt by default, while `--no-trust-vendor-home` or `agents.trust_vendor_homes = false` restores untrusted starts.
- An existing real vendor config has a single untouched `.massorca.bak` copy from before MassOrca's first edit.
