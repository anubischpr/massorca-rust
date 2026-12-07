# Upstream Provenance

This package is a plain-vanilla declarative adaptation of the `poteto-guard` / `poteto-mode` engineering rigor concepts for MassOrca's extension runtime.

- **Upstream source:** `https://github.com/PickleBoxer/claude-plugins`
- **Pinned commit:** `b5644649a014a38805351002d07e68a8f6d57b73`
- **Checked date:** `2026-12-06`

## Adaptation Notes

- Authored as clean declarative files matching MassOrca's `ext-package` manifest schema (`instructions`, `skills`, `subagents`, `agentHooks`, and `settings`).
- Excludes host-specific `hook-runner` scaffolding; the optional `guard-pre-tool` hook executes only `hooks/guard.sh` via MassOrca's gated hook runner when `hooks_enabled` is explicitly enabled.
- Contains no host-specific paths, credentials, or external runtime downloads.
