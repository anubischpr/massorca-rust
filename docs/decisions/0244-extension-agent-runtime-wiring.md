# 0244. Extension Agent Runtime Wiring

Date: 2026-12-06
Status: Accepted

## Context

Item 8 (`I8-0a`, ADR 0243) introduced typed agent contribution registries in `crates/server/src/extension_points.rs` (`mcp_servers`, `agent_hooks`, `instructions`, `output_styles`, `subagents`) alongside lockfile-backed per-package settings (`core_extensions::package_settings`) and profile Vault secrets (`core_vault::Vault`).

Those points needed to flow into live agent launches and hook lifecycles without breaking crate boundaries or security invariants:

- `crates/core-agents` must stay decoupled from `crates/core-extensions` and `crates/ext-package` (no circular or upward dependencies).
- Agent launches and hook processes must respect manifest permissions (`process` for MCP servers, `secrets` for Vault access), package integrity checks, and user-configured settings toggles (`setting_toggle`, category toggles, and `output_style` selection).
- Vault secrets referenced via `secret_ref` settings must never leak into launch instructions, `mcp-config.json`, CLI arguments, logs, error payloads, un-tainted terminals, or hook invocations that lack secret access grants.
- `agentHooks` must run with a clean environment, bounded stdin JSON, regex/glob matcher filtering, and strict process-tree timeouts so hung or failing hooks never stall or crash the service.

## Decision

1. **Runtime boundary (`core-agents::extensions`):**
   - `crates/core-agents/src/extensions.rs` defines plain, extension-agnostic runtime structs (`AgentLaunchExtensions`, `ExtensionInstruction`, `ExtensionOutputStyle`, `ExtensionSubagent`, `ExtensionMcpServer`, `HookContext`, `ExtensionHookEvent`) and the `ExtensionRuntime` trait (`launch_extensions`, `subagents`, `dispatch_hook`).
   - `Agents::set_extension_runtime` registers the host bridge once at service startup without coupling `core-agents` to `core-extensions`.

2. **Server bridge (`crates/server/src/features/extension_runtime.rs`):**
   - `ServerExtensionRuntime` implements `ExtensionRuntime` by reading `ExtensionPoints`, validating package integrity and persisted overrides via `get_package_settings(&extensions, &store, pkg_id)` (failing closed per package if tampered or unreadable), reading bounded regular files (`MAX_EXTENSION_DOCUMENT_BYTES`), and validating MCP commands (`PermissionKind::Process` and package-relative path safety).
   - Non-secret package settings are exposed to MCP server configs via `MASSORCA_EXT_SETTING_*` env entries and to hook processes via bounded JSON on stdin.
   - `secret_ref` settings are resolved through `Vault::environment_for(project_id)` only when `SecretGrant::Provide` is active and manifest `secrets` permissions explicitly allow the referenced secret name (rejecting `MASSORCA_*` and `is_dangerous_env_name` names). Resolved secrets flow strictly through `ProvidedEnv` (zeroizing strings) so `LaunchPlan::holds_secrets` and terminal/session tainting (`credential_guard` / `permission::run_guard`) apply uniformly.

3. **Launch composition & hook lifecycle:**
   - `core-agents::instructions::compose_instructions` appends sanitized, size-capped (`MAX_EXTENSION_INSTRUCTIONS_BYTES`) instruction documents, active output styles, and contributed subagent summaries behind the `DELEGATION_INSTRUCTIONS` contract.
   - `core-agents::launch` writes `run_dir/mcp-config.json` and `run_dir/subagents.json` (setting `MASSORCA_MCP_CONFIG` and `MASSORCA_EXTENSION_SUBAGENTS` env vars), wires `--mcp-config` for Claude and `-c mcp_servers.*` overrides for Codex, and registers active hook events in `claude-settings.json`.
   - `Agents` dispatches `SessionStart`, `PromptSubmit`, `PreToolUse`, `PostToolUse`, `Stop` (async background thread so the process reaper never blocks), and `SubagentStop` hooks through `HostPrograms::run_extension_hook` with `env_clear()`, allowlisted host env, bounded stdin JSON (`MAX_HOOK_CONTEXT_PAYLOAD_BYTES`), and `ProcessTree` timeouts. Secret env vars are passed to a hook only when `HookContext::may_access_secrets` is true and the hook package's `secrets` permission covers the referenced secret.

## Consequences

- `core-agents` stays testable in isolation with fake/stub `ExtensionRuntime` implementations, and `test_hooks_gate` remains intact.
- Toggling any extension setting (`extensions.settings.set`) immediately affects subsequent agent launches and hook dispatches without restarting the service.
- MCP servers and lifecycle hooks reuse existing `HostPrograms` `ProcessTree` timeout isolation and `ProvidedEnv` / `holds_secrets` tainting rather than inventing parallel secret or process-control paths.
