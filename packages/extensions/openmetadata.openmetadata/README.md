# OpenMetadata Extension for MassOrca

Plain-vanilla OpenMetadata data catalog, lineage, glossary, and governance extension.

## Contributions

- **Instructions (`instructions/openmetadata.md`)**: Guides agents to use qualified asset names (`service.database.schema.table`), stay read-only by default, and require confirmation before metadata mutations.
- **Skill (`skills/data-governance/SKILL.md`)**: Provides structured workflows for asset discovery, lineage tracing, ownership/glossary curation, and data quality verification.
- **Optional MCP Server (`openmetadata`)**: Runs `uvx mcp-server-openmetadata` when `mcp_enabled` is turned on.
- **Optional Lifecycle Hooks (`hooks/policy-hook.sh`)**: Four opt-in hooks (`session_start`, `pre_tool_use`, `post_tool_use`, `stop`), all disabled by default.

## Configuration

| Setting | Type | Default | Purpose |
| --- | --- | --- | --- |
| `server_url` | `string` | `""` | OpenMetadata server base API URL (`https://openmetadata.example.com/api`). |
| `read_profile` | `string` | `"reader"` | Read-only service/bot profile name. |
| `write_profile` | `string` | `""` | Optional write-enabled bot profile name. |
| `read_token_ref` | `secret_ref` | `""` | Vault secret name for read-only token (never paste a raw JWT). |
| `write_token_ref` | `secret_ref` | `""` | Vault secret name for optional write token (never paste a raw JWT). |
| `instructions_enabled` | `boolean` | `true` | Enable OpenMetadata governance instructions. |
| `skills_enabled` | `boolean` | `true` | Enable the OpenMetadata data-governance skill. |
| `mcp_enabled` | `boolean` | `false` | Enable the optional OpenMetadata MCP server. |
| `hook_session_start_enabled` | `boolean` | `false` | Enable `session_start` policy hook. |
| `hook_pre_tool_use_enabled` | `boolean` | `false` | Enable `pre_tool_use` policy hook. |
| `hook_post_tool_use_enabled` | `boolean` | `false` | Enable `post_tool_use` policy hook. |
| `hook_stop_enabled` | `boolean` | `false` | Enable `stop` policy hook. |
