# 0231: Cross-workspace terminal references

Status: accepted, 2026-12-05.

## Context

Under decision 0033, each terminal belongs to one workspace for its entire lifetime and is listed under that workspace. In workflows spanning multiple workspaces (such as split panes or coordinator/worker inspection across worktrees in TERM-02), users need to reference an existing terminal of one workspace from another workspace without moving ownership of the terminal or tying its lifecycle to the referencing workspace.

For Milestone 1, cross-workspace terminal references are delivered in the core store, service protocol, client, and CLI (`massorca terminal ref add` / `rm` and `terminal list --workspace`), while leaving the desktop UI untouched.

## Decision

- **Durable reference table.** Store migration `0231-<utc>_terminal_references.sql` adds `terminal_references (workspace_id TEXT NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE, terminal_id TEXT NOT NULL, source_workspace_id TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY (workspace_id, terminal_id))`. Removing the target workspace cascades and deletes its references; removing a reference never kills or closes the terminal or alters the source workspace. Closing a terminal clears its rows, and `terminal.list` skips references whose terminal is no longer held in `TerminalManager` (such as after a service restart).
- **Backwards-compatible protocol and capability.** The service advertises capability `terminal-reference/1` and exposes `terminal.ref_add` and `terminal.ref_remove` taking `TerminalRefTargetParams { workspace, terminal }`. Rather than adding a required field to `Terminal` (which would break desktop struct literals), `TerminalList` gains an optional `references: Vec<TerminalReference>` (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`), where `TerminalReference { terminal: Terminal, referenced_from: String }` identifies the source workspace id.
- **Validation and idempotency.** `terminal.ref_add` refuses missing or `removing` target workspaces (`workspace.not_found`), missing terminals (`terminal.not_found`), and self-workspace references (`request.invalid_params`), and is idempotent when the reference already exists. `terminal.ref_remove` removes only the reference row and is idempotent (`removed: bool`).
- **Security boundaries (`holds_secrets` and `run_guard`).** Terminals marked `holds_secrets: true` require `Permission::HostAdmin` on both `terminal.ref_add` and `terminal.ref_remove`, and `list_scope` filters `holds_secrets` references out for non-HostAdmin callers (such as `--standard` paired devices). Both `terminal.ref_add` and `terminal.ref_remove` are classified as `SCOPED` in `permission/run_guard.rs` and checked by the handlers so an agent run must have scope over both the target workspace and the terminal's source workspace (decision 0191).
- **Client and CLI.** `Client::terminal_ref_add` and `Client::terminal_ref_remove` gate on `terminal-reference/1` (`ClientError::CapabilityMissing`). The CLI adds `massorca terminal ref add <WORKSPACE> <TERMINAL>` and `massorca terminal ref rm <WORKSPACE> <TERMINAL>`, and `massorca terminal list --workspace <WORKSPACE>` renders a `referenced terminals:` table (with `REFERENCED FROM`) and `references` in `--json`.

## Alternatives

- **Adding an optional `referenced_from` field directly to `Terminal` and mixing referenced terminals into `TerminalList.terminals`.** Rejected because changing `Terminal` touches struct literals across `crates/desktop`, and mixing owned and referenced entries in `terminals` blurs ownership during workspace cleanup and listing.
- **Storing references only in memory.** Rejected because workspace links should survive while the service runs and follow SQLite `ON DELETE CASCADE` on target workspace removal.

## Consequences

- `crates/desktop` and `crates/client-ffi` remain untouched in Milestone 1.
- Adding `references` to `TerminalList` breaks internal Rust struct literals of `TerminalList` across `crates/protocol` and `crates/server`, while preserving JSON wire compatibility with older clients and servers.
- Because `TerminalManager` is in-memory (decision 0033), any reference rows remaining across a service restart are ignored by `terminal.list` once the referenced terminal is no longer present.
