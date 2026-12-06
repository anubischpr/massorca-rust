# Context7 for MassOrca

Provides up-to-date, version-specific documentation and code examples for libraries and frameworks through the [Context7](https://context7.com) MCP server.

## Contributions

- **MCP Server (`context7`)**: Launches `npx -y @upstash/context7-mcp` so agents can resolve library identifiers and query current documentation.
- **Instructions (`context7-docs`)**: Guides agents to verify library APIs against Context7 documentation instead of relying on stale training-time memory.
- **Skill (`context7-docs`)**: Supplies a structured lookup workflow in `skills/context7-docs/SKILL.md`.

## Permissions

- **`process` (`npx`)**: Runs the Context7 MCP server process on demand.
- **`secrets` (`CONTEXT7_API_KEY`)**: Optionally forwards a Vault-stored Context7 API key to the MCP server for higher rate limits.

## Settings

- **`api_key_ref`** (`secret_ref`, default `""`): Optional Vault secret name holding a Context7 API key (for example `CONTEXT7_API_KEY`). Never paste a raw token directly into settings.
- **`server_url`** (`string`, default `""`): Optional custom Context7 MCP endpoint URL (placeholder `https://mcp.context7.com/mcp`).
- **`mcp_enabled`** (`boolean`, default `true`): Enable or disable the Context7 MCP server.
- **`instructions_enabled`** (`boolean`, default `true`): Enable or disable injecting Context7 instructions into agent sessions.
- **`skills_enabled`** (`boolean`, default `true`): Enable or disable the Context7 documentation skill.
