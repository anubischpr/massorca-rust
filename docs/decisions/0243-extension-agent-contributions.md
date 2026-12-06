# 0243: Extension agent contributions and per-package settings

Status: accepted, 2026-12-06. Extends decisions 0061 (extension package format), 0062 (review and consent), 0153 (extension points), and 0191 (agent run guard).

## Context

- Extension manifests previously declared `agentAdapters`, `hostPrograms`, `mcpServers`, `tools`, `skills`, `views`, `themes`, `iconThemes`, `agentRules`, and `settings` (`boolean`, `integer`, `number`, `string`), while `ExtensionPoints` only surfaced `tools`, `skills`, `views`, `themes`, and `status_rules`.
- Agent extensions also need declarative `agentHooks`, `instructions`, `outputStyles`, and `subagents`, plus surfacing `mcpServers` through `ExtensionPoints` so `core-agents` (follow-up unit `I8-0b`) and the desktop/UI (`I8-0c`) can consume them cleanly from one point registry.
- Packages configured by users need typed `enum` settings, Vault secret references (`secret_ref`) that never store plaintext secrets in `extension.json` or SQLite `settings`, and RPC/CLI surfaces to inspect and update them.
- Owner decisions Q1-Q3 confirmed: `hook-runner` is discarded; settings support toggles, strings/URLs, enum choices, and Vault `secret_ref`s; and per-package settings reuse `core-store::settings(owner, key, value)` with owner `ext:<package_id>` and no SQL migration.

## Decision

- **`crates/ext-package` manifest additions:**
  - `contributes.agentHooks`: `{ id, event (session_start | prompt_submit | pre_tool_use | post_tool_use | stop | subagent_stop), matcher?, command, args?, setting_toggle? }`. `setting_toggle` must reference a declared `boolean` setting in `contributes.settings`.
  - `contributes.instructions`: `{ id, title?, path }` (referenced file validated).
  - `contributes.outputStyles`: `{ id, name, path, description? }` (referenced file validated).
  - `contributes.subagents`: `{ id, name, description, path }` (referenced file validated).
  - `contributes.settings`: adds `enum` (requiring non-empty unique `choices`) and `secret_ref` (accepting only `null`, empty default in manifest, or a Vault secret name matching `[A-Za-z_][A-Za-z0-9_]{0,63}`), plus optional `help` and `placeholder`.
- **Risk and consent fingerprint:**
  - `instructions`, `outputStyles`, `subagents`, and `agentHooks` each compute `High` risk during manifest review (`INSTRUCTS_AGENTS` for the three prompt/persona documents, `PROGRAM` per hook for `agentHooks`).
  - `core-extensions::review::fingerprint` includes sorted `agent_hooks` entries whenever non-empty so adding, removing, or changing any hook invalidates prior install consent without altering fingerprints of packages without hooks.
- **Extension points (`extension-points/2`):**
  - `crates/server::extension_points::ExtensionPoints` adds registries for `mcp_servers`, `agent_hooks`, `instructions`, `output_styles`, and `subagents`.
  - `ExtensionPointOwner` in `massorca-protocol` adds `mcp_servers`, `agent_hooks`, `instructions`, `output_styles`, and `subagents` with `#[serde(default)]`. The server advertises `extension-points/2` alongside `extension-points/1`.
- **Per-package settings (`extension-settings/1`):**
  - `core-extensions::package_settings` stores overrides in `core-store::settings` under owner `ext:<package_id>`, verifying the installed package against its lockfile hash first (`extension.tampered` on mismatch), validating values against the declared setting schema, rejecting plaintext/invalid `secret_ref` values with `extension.setting_invalid` without echoing input, and clearing `ext:<package_id>` rows when a package is removed.
  - The server exposes `extensions.settings.get` (`Permission::Read`, `READS` in `run_guard`) and `extensions.settings.set` (`Permission::HostAdmin`, `HOST_WIDE` in `run_guard`, publishing `config.changed` with id `ext:<package_id>/<key>`).
  - The CLI exposes `massorca extension settings get <ID>` and `massorca extension settings set <ID> <KEY> <VALUE>` and renders the five new point categories in `massorca extension points`.

## Consequences

- No SQL migration is required, and removing an extension cleans up its stored `ext:<package_id>` settings alongside its files.
- `core-agents` (`I8-0b`) and `desktop` (`I8-0c`) are intentionally left untouched here; wiring runtime hook execution, instruction/output-style/subagent injection into agent runs, and desktop settings UI forms are deferred to those follow-up units.
