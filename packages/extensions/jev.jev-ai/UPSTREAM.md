# Upstream Attribution

- **Package:** `jev.jev-ai`
- **Source:** https://github.com/shitianfang/jev-use
- **Pinned commit:** `541c86caabf1eeb0af929256649d460f2708cb42`
- **Checked:** `2026-12-06`

## Packaging Notes

This is a plain-vanilla MassOrca extension package adapted from the upstream Jev AI fast-judgment and routing concepts.

- No upstream credentials, private URLs, or personal configuration files are bundled.
- Optional API credentials use MassOrca Vault `secret_ref` (`api_key_ref`) rather than plaintext settings.
- Lifecycle `hook-runner` hooks are intentionally omitted; guidance is delivered declaratively via `instructions`, `skills`, `subagents`, and typed `settings`.
