# Upstream Attribution

- **Project:** Context7 (`@upstash/context7-mcp`)
- **Source repository:** https://github.com/upstash/context7
- **Pinned commit:** `1a77754d9e40ecf82849bd55bd5917dc2116cf1c`
- **Checked date:** `2026-12-06`
- **License:** MIT License (Upstash)

## Packaging Notes

This MassOrca extension package is a plain-vanilla packaging of upstream Context7:
- Launches the upstream MCP server via `npx -y @upstash/context7-mcp`.
- Provides plain-vanilla agent instructions (`instructions/context7.md`) and a documentation-lookup skill (`skills/context7-docs/SKILL.md`).
- Declares Vault-backed optional secret access for `CONTEXT7_API_KEY` (`api_key_ref`) and an optional `server_url` override without embedding any private URLs, credentials, or hook-runner scripts.
