---
name: context7-docs
description: Look up up-to-date, version-accurate library and framework documentation through Context7 MCP before writing or updating integration code.
---

# Context7 Documentation Lookup

Use this skill when working with third-party libraries, frameworks, or SDKs whose APIs, options, or patterns change across releases.

## Workflow

1. **Identify the target dependency and version** from the workspace manifest or lockfile (`Cargo.toml`, `package.json`, `pyproject.toml`, `go.mod`, etc.).
2. **Resolve the Context7 library ID** using `resolve-library-id` with the library name and a concise description of the task.
3. **Select the best matching library entry**, prioritizing official sources and the version matching the workspace.
4. **Query the specific topic** using Context7's documentation query tool (`query-docs` or `get-library-docs`) with focused keywords (for example, middleware setup, breaking changes, or configuration schema).
5. **Apply verified APIs only** in code changes, and note clearly if a library is missing or lacks documentation for the exact version in use.
