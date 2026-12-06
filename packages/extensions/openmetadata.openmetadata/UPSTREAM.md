# Upstream Attribution

- **Upstream project:** OpenMetadata
- **Source repository:** https://github.com/open-metadata/OpenMetadata
- **Pinned commit:** `7a1a9c6c63992009d0e1f4b1fe0c807f379e3dc6`
- **Checked date:** `2026-12-06`

## Packaging Notes

This MassOrca extension package provides plain-vanilla OpenMetadata metadata catalog, lineage, glossary, and data governance support:

- Generic governance guidance (`instructions/openmetadata.md`) and skill (`skills/data-governance/SKILL.md`).
- Optional `mcp-server-openmetadata` integration (`uvx mcp-server-openmetadata`) gated behind `mcp_enabled` (default `false`).
- Optional POSIX lifecycle policy hook (`hooks/policy-hook.sh`) for `session_start`, `pre_tool_use`, `post_tool_use`, and `stop`, each gated behind its own boolean setting (default `false`).
- Secret references (`read_token_ref`, `write_token_ref`) via MassOrca Vault `secret_ref` settings only — no embedded credentials, private endpoints, or external runner scaffolding.
