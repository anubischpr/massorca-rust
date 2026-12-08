# 0255: Prototype capture contract, catalog RPCs, and persistent element annotation pins

Status: accepted, 2026-12-08.

## Context

Inventory items `PROTO-02` (`docs/inventory/prototypes.md`) and `WS-41` (`docs/inventory/workspaces.md`) require a deterministic on-disk contract for prototype request folders and a host service catalog + CLI surface before desktop prototype browsing, viewing, and annotation UI (`p5-2`, `p5-3`, `p5-4`) can consume live data.

Previously:
- `crates/desktop/src/model/service_view.rs` hardcoded `prototypes: 0` with no backing service RPC or folder contract.
- `crates/core-files` enforced workspace containment for `file.*` and `git.file_content` (`decisions/0103`, `decisions/0136`), with no prototype manifest or annotation pin reader/writer.

## Decision

- **D1 Request folder and capture manifest contract (`crates/core-files/src/prototypes.rs`).**
  - A prototype request set lives in `<workspace>/prototypes/<request-id>/` (canonical) or `<workspace>/visuals/prototypes/<request-id>/` and is recognized when `request.json` and/or `manifest.json` is present.
  - All request ids and set-relative paths reject `.` and `..` segments, `.git` segments, NUL bytes, rooted paths, drive letters, and symlink/junction escapes outside the workspace root via `ContainedRoot` (`open_dir_in_place` / `open_file`).
  - Directions are discovered deterministically from `A.html`..`Z.html` (version 1) and `A-v2.html`..`Z-v<N>.html` (version `N >= 2`), enriched with optional `directions.json` (`name`, `tradeoff`, `file`) and `merge-plan.json` presence, and sorted ascending by letter and version.
  - Persistent element annotation pins are stored atomically in `<set>/annotations.json` (`schema_version: 1`) using temp-file write + `sync_all` + `persist`.
  - Scanning per workspace is capped at `MAX_SETS_PER_WORKSPACE` (128, reading newest folder ids first) and globally at `MAX_CATALOG_SETS` (512).

- **D2 RPC surface (`prototypes/1`) and event notifications.**
  - Add capability `prototypes/1` (`capabilities::PROTOTYPES`) and methods `prototype.list` (`Permission::Read`), `prototype.get` (`Permission::Read`), and `prototype.annotate` (`Permission::Workspace`).
  - `prototype.list` filters by optional `workspace`, `project`, `agent`, and `include_archived` (default `false`), returns `sets` plus `active_count` for sidebar badges (`WS-41`).
  - `prototype.get` resolves a set by `id` (with optional `workspace` disambiguation, returning `selector.ambiguous` when present in multiple workspaces and `prototype.not_found` when absent), and optionally returns bounded UTF-8 HTML (`include_html: true`).
  - `prototype.annotate` supports `upsert` (create or merge/replace update) and `delete` over `annotations.json` and publishes `ChangeEvent { topic: "prototypes.changed", id: workspace_id }`.
  - All new optional/additive fields use `#[serde(default)]` and new enums (`PrototypeFileKind`, `PrototypeAnnotationAction`) include `#[serde(other)] Unknown`.

- **D3 Run-identity scoping (`run_guard.rs`, decision [0191](0191-run-identity-scoping.md)).**
  - `prototype.list` and `prototype.get` belong to `READS` (checked upfront when `workspace`/`project` is passed, and filtered/verified via `require_run_scope` in handlers).
  - `prototype.annotate` belongs to `HANDLER` and checks `require_run_scope` against the resolved set's workspace and project before writing `annotations.json`.

- **D4 CLI surface (`massorca prototype list|show|annotate`).**
  - Add `massorca prototype list|show|annotate`, command descriptors in `crates/server/src/features/prototypes/commands.rs`, `docs/cli.md` entries, and integration tests in `crates/cli/tests/prototypes.rs`.

## Alternatives

- **Storing prototype sets and annotations in SQLite migrations:** Rejected for this unit because `request.json` and `A.html`..`Z.html` are agent-written files inside the workspace folder (`PROTO-02`), `crates/core-store/src/migrations.rs` is out of scope, and keeping `annotations.json` alongside the captured set keeps sets self-contained and portable.
- **Unrestricted directory scans without manifest markers:** Rejected because repositories may contain unrelated `prototypes/` folders; requiring `request.json` or `manifest.json` prevents false positives.

## Consequences

- `p5-2`, `p5-3`, and `p5-4` can consume `prototype.list`, `prototype.get`, `prototype.annotate`, and `prototypes.changed` without inventing ad-hoc schemas.
- Known gaps: Chat-composer prototype detection (`PROTO-01`), `prototypes.createRequest` / hidden-instruction injection, attachment upload RPCs (`prototypes.writeAttachment`), design system `design/system/` parsing (`PROTO-10`), merge-plan execution (`PROTO-08`), and desktop GPUI views (`p5-2`..`p5-4`) remain outside this decision.
