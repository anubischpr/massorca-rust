# 0230: Workspace manual row name and immutable workspace identity

Status: accepted, 2026-12-05.

## Context

In the Milestone 1 workspace inventory (`docs/inventory/workspaces.md`), two related gaps remained open:

1. **WS-09 (manual one-line row name):** `workspace.update` supported only `name` (subject to identifier and branch/folder safety rules) and `comment` (free-form note). Workspaces — both git worktrees and plain folders — lacked an independent, single-line manual display label (`row_name`) for catalog rows.
2. **WS-29 (workspace identity stability and session reference migration):** In the previous Electron app, a worktree ID was derived from `<repoId>::<path>`, so renaming a folder changed its ID and required migrating session references across tab groups (`worktree-identity-migration-session-refs.ts`). We need to record explicitly why that path-ID migration does not apply to `massorca-rust`.

For Milestone 1, `row_name` is delivered in the store, domain, service protocol, client, and CLI, while desktop one-line row UI rendering is deferred out of Milestone 1.

## Decision

- **Store (`WS-09`):** Migration `0232-202612052004_workspace_row_name.sql` adds a nullable `row_name TEXT` column to `workspaces`. Existing rows read as `None` without rewriting any row. Following decisions 0187 and 0202, `WorkspaceRow` keeps its fields unchanged; `Store::workspace_row_name` and `Store::set_workspace_row_name` read and write the column independently.
- **Normalization and validation:** `workspace.update` accepts `row_name: Option<String>`:
  - `None` leaves `row_name` unchanged.
  - `Some(text)` trims leading and trailing whitespace; an empty or whitespace-only value clears `row_name` to `None`.
  - Non-empty trimmed text containing control characters (including `\n`, `\r`, `\t`, and `\0`) is refused with `request.invalid_params`.
  - Changing `row_name` (or `comment`) does not modify `name`, `branch`, `path`, `id`, or `name_generated`, and applies equally to worktree, folder, and in-place workspaces. When `name` is also provided and fails validation or conflicts, nothing is mutated.
- **Protocol and capability:** `Workspace` and `WorkspaceUpdateParams` gain optional `row_name: Option<String>` with `#[serde(default, skip_serializing_if = "Option::is_none")]`, keeping JSON wire compatibility with older peers. The server advertises capability `workspace-row-name/1` and publishes `workspace.updated` when `workspace.update` succeeds. `Client::workspace_update` gates `row_name.is_some()` on `workspace-row-name/1` (`ClientError::CapabilityMissing`) so an older host never silently drops the field.
- **CLI:** `massorca workspace update <WORKSPACE> --row-name <ROW_NAME>` sets or clears (`""`) `row_name`. `workspace show` and `workspace current` print `row name: <ROW_NAME>` when set, `workspace update` prints `row name: <ROW_NAME>` when set, and `workspace list` includes a `ROW NAME` column (`-` when unset).
- **Immutable UUID workspace IDs (`WS-29`):** Every workspace in `massorca-rust` is assigned an immutable UUID v7 (`new_id()` in `crates/core-store/src/lib.rs`, used in `crates/core-workspace/src/create.rs` and `crates/core-workspace/src/in_place.rs`). Renaming a workspace (`workspace.update`, `workspace.rename`) or updating its `row_name` never changes `workspace.id` or moves its folder, so persisted agent sessions, terminals, and parent links remain valid without any path-ID reference migration. Cross-workspace terminal references are handled separately by `TERM-02` (decision 0231).

## Alternatives

- **Adding `row_name` to `WorkspaceRow`:** Rejected for the same reason as decisions 0187 and 0202 — it forces churn across store and domain test struct literals with no behavioral benefit.
- **Replacing `Workspace.name` with a free-form label:** Rejected because `name` is used in workspace selectors, unique collision checks, and folder/branch naming rules, whereas `row_name` is purely a display label.
- **Adding a dedicated `workspace.set_row_name` method:** Rejected because `workspace.update` already owns mutable workspace metadata (`name`, `comment`) and publishes `workspace.updated`.

## Consequences

- Full Rust struct literals of `Workspace` and `WorkspaceUpdateParams` set `row_name: None`.
- Older clients and servers keep interoperating on JSON payloads without `row_name`; clients with `row_name` fail fast with `CapabilityMissing` against pre-`workspace-row-name/1` hosts.
- Desktop UI rendering of `row_name` in sidebar rows remains deferred out of Milestone 1; desktop struct literals only initialize `row_name: None`.
