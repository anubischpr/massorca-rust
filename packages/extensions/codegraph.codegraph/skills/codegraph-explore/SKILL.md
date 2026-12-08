---
name: codegraph-explore
description: Explore repository architecture, call graphs, symbol references, and change impact using CodeGraph MCP tools before editing code.
---

# CodeGraph Explore

Use CodeGraph's AST and call-graph tools to navigate unfamiliar codebases and evaluate the blast radius of proposed edits.

## Workflow

1. **Locate symbols first:** Search for target functions, classes, structs, or modules by symbol name rather than scanning entire directories.
2. **Trace call paths:** Inspect incoming callers (who depends on this symbol) and outgoing callees (what this symbol depends on) to build an accurate mental model.
3. **Evaluate impact before modifying:** For any shared helper, type, or API boundary, list all impacted callers and associated tests before writing changes.
4. **Re-check after edits:** Confirm updated signatures and references remain consistent across all call sites.
