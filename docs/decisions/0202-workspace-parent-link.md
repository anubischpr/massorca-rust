# 0202: Workspace parent link

Status: accepted, 2026-12-01.

## Context

WS-21 (`docs/inventory/workspaces.md`) asks for a workspace that can record its parent: the workspace it was created from,
by an orchestration run, by a CLI call made from a terminal in another workspace, or by hand. Agent delegation already
records a parent for a session (decision 0055), but nothing links one workspace to another. The coverage note says so:
"No manual link."

The first version covers only the link made by hand. The origins for orchestration and the CLI are reserved in the
data and the wire, so a later change writes them without a new step.

## Decision

- Store: `workspaces.parent_workspace_id` (a reference to `workspaces(id)`, `ON DELETE SET NULL`) and
  `workspaces.parent_origin` (text), both nullable, added by the step `0200-202612010755_workspace_parent.sql`. Every row
  that exists before the step has no parent, and no row is rewritten. `WorkspaceRow` keeps its fields, as decision 0187
  did; the store reads the link with `workspace_parent` and writes it with `set_workspace_parent`.
- The parent is a workspace id, never a path. Removing a parent clears its children's links, so no child keeps an id that
  names nothing. A workspace made later at the same path has a new id and inherits no link.
- Removal: removing a workspace, or forgetting a project with its workspaces, publishes `workspace.updated` once for
  each child whose parent link that removal released. The children are read under the mutation lock before the row goes,
  so a child linked to another parent, or unlinked earlier, gets nothing. `workspace.set_parent` takes the same lock, so
  no link can appear between that read and the delete. The origin of each released link is cleared with it, in the same
  transaction as the delete.
- Origin: `manual` is written by this build. `orchestration` and `cli` are reserved and not written yet. `unknown` is what
  a value a newer build wrote reads as. On the wire the origin is `manual`, `orchestration`, `cli` or `unknown`.
- Protocol: a workspace view carries `parent` (`{"id", "origin"}`) only when it has a parent. Capability
  `workspace-lineage/1` offers three things: `workspace.set_parent`, the `parent` field of a workspace, and the `parent`
  filter of `workspace.list`.
- `workspace.set_parent` takes `workspace` (a selector) and either `parent` (a selector) or `no_parent: true`. It needs
  permission `workspace`, returns the child, and publishes `workspace.updated` for the child. The spec calls the clearing
  flag `noParent`; on the wire every field of this protocol is snake_case, so it is `no_parent`.
- Refusals: a workspace as its own parent, and a link that closes a loop at any depth, are refused with
  `workspace.parent_cycle`. An unknown workspace is refused with `workspace.not_found`. A request that sends both `parent`
  and `no_parent`, or neither, is refused with `request.invalid_params`. A refused request changes nothing.
- Children: `workspace.list` takes `parent` and lists only the workspaces whose parent it is. The archive rule still
  applies, so archived children are left out unless `include_archived` asks for them. There is no separate children method.
- Folder workspaces can be parents and children.
- Agent runs: `workspace.set_parent` is scoped by the workspace it names. For `workspace.set_parent` and `workspace.list`,
  `parent` names a workspace, not a session, so the run guard checks it against the run's scope as well. An agent run cannot
  link a workspace outside its scope as a parent, nor list the children of one.
- Client: `workspace_set_parent`, and a `workspace.list` with `parent`, are refused on the client with `CapabilityMissing`
  before anything is sent to a service without `workspace-lineage/1`. An older service would ignore the filter and list
  every workspace.
- CLI: `workspace parent set <WORKSPACE> <PARENT>`, `workspace parent clear <WORKSPACE>`, `workspace list --parent
  <WORKSPACE>`. `workspace show` prints a `parent:` line with the id and the origin when there is a parent.

## Consequences

- Full struct literals of the workspace view and of `WorkspaceListParams` set the new fields: `parent: None`. The PR
  lists them under "Breaks literals of". Literals that use struct update are unchanged.
- A child whose parent is removed gets one `workspace.updated`, so a client reads its link again. The parent's own
  `workspace.removed` is unchanged. A child whose link the removal did not release gets nothing.
- Only `manual` links are written in this version. Orchestration and CLI links need their own decisions for who may set
  them and what a run may change.
- Desktop and mobile show no lineage yet. The sidebar nesting that WS-35 describes is a later change.
- A service that predates `workspace-lineage/1` is never sent the calls, so the client reports the missing capability.

## Alternatives considered

- A separate `workspace.children` method. It answers the same question as the filter and adds a method, a descriptor and a
  CLI command. The filter reuses `workspace.list` and its archive rule.
- Parent columns on `WorkspaceRow`. That would change about thirty struct literals across the crates for no gain in
  behaviour; decision 0187 avoided the same change.
- A link stored by path. A path reused by a new workspace would inherit the link, which the inventory forbids.
