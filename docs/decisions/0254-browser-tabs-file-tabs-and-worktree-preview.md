# 0254: Browser tabs, file/diff tabs, and stable worktree localhost preview URLs

Status: accepted, 2026-12-08.

## Context

Inventory items `CLI-15` (`docs/inventory/cli.md`), `CLI-09` (`docs/inventory/cli.md`), and `BRW-07` (`docs/inventory/browser-and-devices.md`) cover workspace-scoped browser tabs, opening file and diff tabs (including HTML `--preview`), and mapping localhost dev servers to stable per-worktree `.orca.localhost` preview hosts.

Previously:
- Decision [0026](0026-browser-pane-engine.md) defined the future `wry` web engine direction for the desktop pane, with no protocol methods, server tab registry, or CLI commands.
- `crates/server/src/features/port_urls.rs` extracted printed localhost URLs and guessed URLs for `host.ports` (decision [0131](0131-port-forwarding.md)), without per-worktree hostname mapping.
- `crates/server/src/features/files.rs` and `crates/cli/src/file.rs` offered read-only `file ls`, `file cat`, `file recorded`, and `file search`, with no `file open` or `file diff` tab RPCs or CLI commands.

## Decision

- **D1 Browser tab capability and RPCs (`browser-tabs/1`).**
  - Add capability `browser-tabs/1` (`capabilities::BROWSER_TABS`) and methods `browser.open` (`Permission::Workspace`), `browser.list` (`Permission::Read`), `browser.switch` (`Permission::Workspace`), and `browser.close` (`Permission::Workspace`).
  - Maintain an in-memory per-workspace registry (`BrowserTabBook`) bounded to `MAX_TABS_PER_WORKSPACE` (64) tabs per workspace, tracking `active_tab_id` per workspace. Read-only `browser.list` never mutates `active_tab_id`. Closing an active tab promotes an adjacent remaining tab if one exists.
  - `browser.open` accepts only `http://`, `https://`, or `about:blank` (rejecting `file://`, `javascript:`, `data:`, control characters, and whitespace with `request.invalid_params`).
  - Publish `ChangeEvent { topic: "browser.tabs_changed", id: workspace_id }` on `open`, `switch`, `close`, HTML `file.open --preview`, and workspace removal cleanup so desktop subscribers (`p3-3-ui`) stay synchronized without polling.

- **D2 File and diff tab capability and RPCs (`file-tabs/1`).**
  - Add capability `file-tabs/1` (`capabilities::FILE_TABS`) and methods `file.open` (`Permission::Workspace`), `file.diff` (`Permission::Workspace`), and `file.tabs` (`Permission::Read`).
  - Maintain an in-memory per-workspace registry (`FileTabBook`) bounded to 64 tabs per workspace. Re-opening the same `(workspace_id, kind, path, preview, diff_target)` updates the existing tab idempotently. Tabs default to `focus: false` unless `--focus` is requested.
  - `file.open` verifies workspace containment and regular-file status via `massorca_core_files` (`file.outside_workspace`, `file.git_folder`, `file.not_a_file`, `file.not_found`). When `--preview` targets an `.html`/`.htm` file, the server derives a canonical `file://` URL from the already-contained workspace file, upserts a preview `BrowserTab`, links `browser_tab_id` and `preview_url` on the `FileTab`, and publishes both `browser.tabs_changed` and `file.tabs_changed`.
  - `file.diff` validates a workspace-relative path (refusing `.git` and `..`), requires a `WorkspaceKind::Worktree` (`git.not_a_repository` for folder workspaces), supports `unstaged` (default), `staged`, `head`, and `from`/`to` revision comparisons, and records `preview` and `focus`.

- **D3 Stable worktree localhost preview URLs (`BRW-07`).**
  - Extend `port_urls.rs` with `WorktreePreviewBook`, assigning each workspace a deterministic sanitized DNS label `<label>.orca.localhost` (up to 48 characters, disambiguated with a 6-hex workspace-id suffix on cross-project name collisions) without starting any OS HTTP proxy servers or binding local ports.
  - `browser.open` with `preview: true` maps either `--port <PORT>` or an explicit localhost/`127.0.0.1`/`[::1]` URL onto `<scheme>://<label>.orca.localhost:<port><path>`, storing both `preview_host` and `target_url` on `BrowserTab`. Non-localhost URLs with `preview: true` are refused with `request.invalid_params`.
  - Removing a workspace (`workspace.remove`) clears its browser tabs, file tabs, and `WorktreePreviewBook` label reservation.

- **D4 Backward compatibility and run-identity scoping (decision [0191](0191-run-identity-scoping.md)).**
  - All new optional fields in `BrowserOpenParams`, `BrowserListParams`, `BrowserSwitchParams`, `BrowserCloseParams`, `BrowserTab`, `BrowserClosed`, `FileOpenParams`, `FileDiffTabParams`, `FileTabsParams`, `FileTab`, and `FileTabsList` use `#[serde(default)]`, and new enums (`FileTabKind`, `FileDiffTarget`) include `#[serde(other)] Unknown`. Clients guard all calls on `browser-tabs/1` and `file-tabs/1`.
  - In `run_guard.rs`, `browser.open`, `file.open`, and `file.diff` are `SCOPED` by `workspace`; `browser.list` and `file.tabs` are in `READS` (with cross-workspace listings filtered by `require_run_scope`); `browser.switch` and `browser.close` are `HANDLER`-checked against the resolved tab's workspace and project scope.

- **D5 CLI surface and documentation.**
  - Add `massorca browser open|list|switch|close` and `massorca file open|diff|tabs`, updating `docs/cli.md`, `command_coverage`, `browser_tabs`, and `file_tabs` integration tests.

## Alternatives

- **Persisting browser and file tabs in SQLite migrations:** Rejected for this unit because tab state is transient per service run, `crates/core-store/src/migrations.rs` is out of scope, and the desktop UI subscriber (`p3-3-ui`) consumes live `events.subscribe` updates and `browser.list`/`file.tabs` queries.
- **Binding an HTTP/HTTPS reverse proxy daemon for `.orca.localhost`:** Rejected for this unit so core RPC/CLI delivery touches no external servers or OS listeners; `<label>.orca.localhost:<port>` preserves distinct per-worktree origins without a privileged port-80 proxy.

## Consequences

- Agents and users can open, list, switch, and close workspace-scoped browser tabs, open file/diff tabs, preview workspace HTML files, and obtain collision-free `.orca.localhost` preview URLs via RPC and CLI.
- Known gaps: Desktop GPUI Work-panel subscription (`p3-3-ui`), live `wry` web-engine rendering (decision [0026](0026-browser-pane-engine.md)), automatic port-scanner pushing, HTTP reverse-proxy forwarding on port 80/443, and `file open-changed` remain outside this decision.
