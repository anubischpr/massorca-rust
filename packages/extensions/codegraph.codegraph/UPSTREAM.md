# Upstream Attribution

- **Source:** https://github.com/colbymchenry/codegraph
- **Pinned commit:** `2571b3d11a82e945527ae2138d3f8ffa0cd89267`
- **Checked:** `2026-12-06`

## Packaging Notes

This package is a plain-vanilla MassOrca extension wrapper around upstream CodeGraph:
- Contributes AST/call-graph impact-analysis instructions (`instructions/codegraph-impact.md`), the `codegraph-explore` skill (`skills/codegraph-explore/SKILL.md`), and the `codegraph-mcp` MCP server declaration (`["codegraph", "serve", "--mcp"]`).
- Bundles no vendor binary and registers no `agentHooks` (`hook-runner` hooks).
- Expects the `codegraph` CLI to be installed on `PATH` at runtime.
