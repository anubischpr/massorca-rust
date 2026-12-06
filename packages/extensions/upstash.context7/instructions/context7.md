# Context7 Documentation Lookup

When implementing, debugging, or reviewing code that uses external libraries, SDKs, or frameworks:

1. **Prefer live documentation over memory.** Before writing non-trivial library calls or assuming configuration schemas, use the Context7 MCP server to fetch current documentation for the exact library version in the project.
2. **Resolve the library ID first.** Call `resolve-library-id` with the package or framework name and inspect the returned matches (checking trust, coverage, and version alignment with the project's lockfile or manifest).
3. **Query focused topics.** Fetch documentation for the specific API, migration guide, or configuration topic you need rather than broad overviews.
4. **Cross-check versions.** If the project pins a specific major version (from `Cargo.toml`, `package.json`, `pyproject.toml`, or `go.mod`), match that version when selecting the library ID or interpreting examples.
