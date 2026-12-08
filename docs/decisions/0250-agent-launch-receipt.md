# 0250: Unified `agent.launch` intent RPC, launch receipt, and CLI

Status: accepted, 2026-12-08.

## Context

Inventory row AG-08 (`docs/inventory/agents.md`) asks for a single launch intent API (`agent.launch`) that lets a caller (CLI, desktop, phone, or automation) start an agent in a workspace without orchestrating workspace lookup/creation and agent startup in separate steps, and without losing why a requested structured chat fell back to a terminal or what happened to the initial prompt.

Previously:
- Decision [0175](0175-workspace-startup-agent.md) added `startup_agent` to `workspace.create`, which creates a new workspace first and then starts a terminal or strict chat agent, but does not resolve existing workspaces, does not support find-or-create, does not perform non-silent mode fallback, and returns `StartupAgentOutcome` rather than a structured launch receipt.
- `agent.start` and `agent.chat.start` remained separate entry points, leaving callers to stitch workspace lookup/creation, mode selection, and prompt delivery confirmation together.

## Decision

- **D1 Capability and method.** Add capability `agent-launch/1` (`capabilities::AGENT_LAUNCH`) and RPC method `agent.launch` (`agents::LAUNCH`) at `Permission::Workspace`. Clients refuse `agent.launch` before sending if the service does not offer `agent-launch/1`.
- **D2 Target resolution and workspace placement.** `AgentLaunchParams` carries optional top-level `workspace` and `project` selectors, `create_workspace` options (`name`, `branch`, `base`, `existing_branch`, `refresh_base`, `path`, `no_setup`, `unique_name`, `name_generated`, `in_place`), and `create_if_missing: bool`:
  1. `workspace` without `project`: resolves an existing workspace (`existing` placement); fails with `workspace.not_found` or `selector.ambiguous` when unresolved.
  2. `project` without `workspace`: creates a new workspace in `project` via `create_workspace_once` (`created` placement), publishes `workspace.created`, and starts any trusted `orca.yaml` setup script.
  3. Both `workspace` and `project`: searches workspaces belonging to `project` first. If matched, reuses it (`existing` placement). If absent and `create_if_missing` is true, creates it in `project` (`created` placement); otherwise fails with `workspace.not_found`.
  4. Neither `workspace` nor `project`: starts a no-project session in its own folder under `conversations.folder` per decision [0094](0094-no-project-sessions-and-session-options.md) (`conversation` placement).
  - Pre-validation (blank `kind`, prompt validation via `launch::check_prompt`, empty or reserved `request_id`, invalid flag combinations, run bypass refusal, and kind existence/enabled/declaration checks when `project` is set) runs before creating any workspace so invalid requests leave no orphan workspace behind.
- **D3 Mode negotiation and non-silent fallback (`LaunchModeReceipt`).** `AgentLaunchParams.mode` takes `terminal` (default), `chat`, or `auto`, plus `fallback: bool`:
  - `terminal`: starts via `agent.start` (`actual: terminal`).
  - `chat` without `fallback`: requires structured chat (`agent.chat.start`); refuses terminal-only `cols`, `rows`, or `args` with `request.invalid_params` and unsupported kinds/versions with `agent.chat_unsupported`.
  - `auto`, or `chat` with `fallback: true`: attempts structured chat unless terminal-only options (`cols`, `rows`, `args`) are present; if terminal-only options are present or `agent.chat.start` refuses with `agent.chat_unsupported`, falls back to a terminal run and sets `mode.fallback = true`, `mode.reason_code`, and a plain-language `mode.reason` sentence (plus a warning) so a downgrade is never silent.
- **D4 Prompt delivery receipt (`LaunchDeliveryReceipt`).** `AgentLaunchReceipt.delivery` reports `status`: `none` (no prompt supplied), `handed_to_terminal` (passed to a terminal launch), `sent_to_chat` (sent as the opening structured chat message), or `unconfirmed` (on `request_id` replay, signaling that the initial prompt was already submitted once and must not be resent).
- **D5 Idempotency (`request_id`).** `agent.launch` derives `agent.launch:<request_id>:workspace` for workspace creation and `agent.launch:<request_id>:agent` for session creation. A repeated call finds the existing session by `request_id`, verifies run scope, returns `replayed: true`, and sets `delivery.status = unconfirmed` when a prompt was supplied.
- **D6 Run identity scoping (decision [0191](0191-run-identity-scoping.md)).** `agent.launch` is classified as `SCOPED` in `run_guard.rs`. Because `workspace` and `project` are top-level keys on `AgentLaunchParams`, `run_guard` enforces scope on every named place (and rejects no-project launches from an agent run). When `create_if_missing` is true and `project` is present and verified in scope, an as-yet-uncreated `workspace` name passes the guard and is scoped to that `project` in the handler (while any existing out-of-scope workspace still fails). Runs receive `SecretGrant::Withhold` and may not request bypass modes, arbitrary `args`, or disallowed `env`.
- **D7 Protocol compatibility and CLI.** All new optional fields use `#[serde(default)]` and all new enums include `#[serde(other)] Unknown`. CLI adds `massorca agent launch` (keeping `--mode` for permission mode and adding `--surface terminal|chat|auto`, `--chat`, `--fallback`, `--project`, `--name`, `--branch`, `--base`, `--existing-branch`, `--refresh-base`, `--path`, `--no-setup`, `--unique`, `--in-place`, `--create-if-missing`, and `--request-id`).

## Alternatives

- **Wrapping `workspace.create` with `startup_agent` only:** Rejected because it cannot target existing workspaces, does not support find-or-create, never performs chat-to-terminal fallback, and returns `Workspace` rather than an agent launch receipt.
- **Nested tagged `target` object instead of top-level `workspace`/`project`:** Rejected because `run_guard.rs` inspects top-level place keys (`workspace`, `project`) across all scoped methods; keeping them top-level preserves uniform enforcement without special-casing `places_of`.

## Consequences

- Callers can replace two-step `workspace.create` + `agent.start`/`agent.chat.start` flows with a single `agent.launch` call and inspect `placement`, `mode`, and `delivery` on `AgentLaunchReceipt`.
- `workspace.create` with `startup_agent` (decision 0175) remains supported for backwards compatibility.
- Known gaps: draft-prompt seeding (AG-06), reusing an existing running terminal pane or overriding `start_cwd` outside the workspace root, and migrating the desktop start page to call `agent.launch` remain outside this decision's implementation.
