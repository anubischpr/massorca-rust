# 0187: Workspace archive and pin

Status: accepted, 2026-11-30.

## Context

WS-44 (`docs/inventory/coverage.md`) lists the workspace CLI as missing project groups, move, archive and pin, because
the store had no field for archive or pin (decision 0089 says so). Agent sessions already hide with a durable flag that
`agent list` leaves out unless asked (decision 0163). Project groups and move are not settled by the docs and stay open.

The name `archive` is taken: `WorkspaceArchive` and `workspace_archive` name the archive script that runs before a
worktree is removed (decision 0095). The new flag uses `archived` and `workspace.archive`, and reuses neither name.

## Decision

- Store: `workspaces.archived` and `workspaces.pinned` are integer columns, `NOT NULL DEFAULT 0`, added by the step
  `0180-202611300736_workspace_archive_pin.sql`. Every existing row reads as neither, and no row is rewritten.
- Protocol: `Workspace` carries `archived` and `pinned`, and `WorkspaceListParams` carries `include_archived`. Each is
  absent from the JSON when false, so a workspace that is neither keeps its wire shape.
- Capability `workspace-archive/1` offers `workspace.archive`, `workspace.unarchive`, and `include_archived` on
  `workspace.list`. Capability `workspace-pin/1` offers `workspace.pin` and `workspace.unpin`. All four methods take a
  `WorkspaceRef`, need permission `workspace`, and return the updated `Workspace`.
- `workspace.list` leaves archived workspaces out unless `include_archived` is set. The order does not change: the
  listing stays oldest first.
- Pinning is store only. A pin orders no listing: no doc defines a pinned order, and the old app's sort is not verified,
  so no sort is added. A pin is shown as `pinned` on the workspace and nothing else follows from it.
- Archiving and pinning change only their own flag. A repeated call succeeds and changes nothing. An unknown workspace
  is refused with `workspace.not_found`. Each call publishes `workspace.updated`.
- The client sends `include_archived` only to a service that offers `workspace-archive/1`, and refuses the archive and
  pin calls before sending when the service does not offer their capability (`CapabilityMissing`).
- CLI: `workspace archive|unarchive|pin|unpin <WORKSPACE>`, and `workspace list --archived`, which lists the archived
  workspaces too, among the others, as `agent list --archived` does. Each command prints the workspace; `--json` carries
  the flags.
- Out of scope: project groups and move. WS-44 keeps them open until their meaning is settled.

## Consequences

- Struct literals that build `Workspace` or `WorkspaceListParams` in full set the two new fields to false. Literals that
  use struct update are unchanged.
- An archived workspace leaves the default listing of every client, including the desktop, which does not yet show or
  act on archived or pinned state.
- A service that predates these capabilities is never sent the calls, so the client reports the missing capability
  instead of dropping the request.
