# CodeGraph Extension

Plain-vanilla MassOrca extension package for [CodeGraph](https://github.com/colbymchenry/codegraph) local AST and call-graph code intelligence.

## Requirements

- The `codegraph` CLI available on `PATH` (for example via `npm install -g @colbymchenry/codegraph`).

## Contributions

- **MCP server (`codegraph-mcp`):** Runs `codegraph serve --mcp` under scoped `process` permission (`programs: ["codegraph"]`).
- **Instructions (`codegraph-impact`):** Guides agents to run call-graph and symbol-impact checks before editing shared code.
- **Skill (`codegraph-explore`):** Provides a structured workflow for graph-first code navigation and blast-radius analysis.

## Settings

- `mcp_enabled` (`boolean`, default `true`): Enable or disable the `codegraph-mcp` MCP server.
- `instructions_enabled` (`boolean`, default `true`): Enable or disable injecting `codegraph-impact` instructions.
- `skills_enabled` (`boolean`, default `true`): Enable or disable the `codegraph-explore` skill.
- `auto_index_enabled` (`boolean`, default `false`): Allow automatic workspace indexing when invoked.
