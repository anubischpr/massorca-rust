# Upstream Attribution

- **Package**: `gentleman.engram`
- **Upstream repository**: https://github.com/Gentleman-Programming/engram
- **Pinned commit**: `11521f4f3776db6d94dc17c11731bad35b71c7bc`
- **Checked date**: `2026-12-06`

## Plain-Vanilla Adaptation Notes

This MassOrca extension package is a clean-room, plain-vanilla packaging of the Engram persistent memory workflow and MCP entry point:

1. **`instructions/memory-protocol.md`**: Distills the core Engram persistent-memory lifecycle (`mem_context`, `mem_search`, `mem_get_observation`, `mem_save`, `mem_update`, and `mem_session_summary`) without machine-specific paths, personal endpoints, or host-specific hooks.
2. **`skills/memory-hygiene/SKILL.md`**: Provides portable guidance on structuring observations (`What`, `Why`, `Where`, `Learned`), maintaining stable `topic_key` namespaces, and scrubbing credentials before persisting memory.
3. **`mcpServers` (`engram-mcp`)**: Declares `["engram", "mcp"]` under a scoped `process` permission (`programs: ["engram"]`) and an optional Vault-backed `secrets` permission (`names: ["ENGRAM_AUTH_TOKEN"]`). No binary is bundled.
4. **Configuration (`contributes.settings`)**: Exposes typed MassOrca settings (`server_url`, `auth_token_ref` as `secret_ref`, and `instructions_enabled` / `skills_enabled` / `mcp_enabled` / `auto_capture_enabled` toggles) with empty/generic defaults.
5. **Omissions**: No shell lifecycle hooks are included; lifecycle orchestration remains strictly inside MassOrca's gated extension runtime.
