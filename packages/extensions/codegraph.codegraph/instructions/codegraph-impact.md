# CodeGraph AST and Impact Analysis

When working in a repository with CodeGraph available, use graph queries to understand symbol relationships and change impact before modifying shared code.

## Guidelines

1. **Map before editing:** Query symbol definitions, callers, callees, and type references with CodeGraph MCP tools before opening or rewriting multiple files.
2. **Assess impact radius:** Before changing a public signature, shared helper, trait, or data schema, inspect direct and transitive callers to identify every affected call site and test.
3. **Verify cross-module edges:** Trace interface implementations and dynamic or re-exported symbol references so refactoring does not leave stale call sites.
4. **Graceful fallback:** If the workspace has not been indexed or `codegraph` is unavailable on `PATH`, fall back to standard text search and targeted file reads.
