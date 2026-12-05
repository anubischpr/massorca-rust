# 0232: Opt-in vault environment for plain terminals

Status: accepted, 2026-12-04.

## Context

Agent runs started in a workspace receive the profile vault's global and project secrets via `Vault::environment_for(project)` (decision 0071), while plain terminals created with `terminal.create` start without vault secrets and with `holds_secrets: false`. Users who open an interactive shell in a workspace sometimes want those same project and global secrets available in the terminal environment without exposing them by default to every plain terminal or to reduced-scope paired devices.

Meanwhile, decision 0097 stores Marketplace service credentials under `service:<id>` scopes in the same `secrets` table, and forbids passing those tokens to agent or terminal processes (`Vault::environment_for` reads only `global` and `project:<id>`).

## Decision

- **Opt-in wire flag and capability.** `TerminalCreateParams` adds an optional `include_secrets: bool` field (`#[serde(default, skip_serializing_if = "std::ops::Not::not")]`, defaulting to `false`). The service advertises capability `terminal-secrets-env/1`. Older clients and servers keep working unchanged when `include_secrets` is omitted or `false`.
- **Client capability gate.** `Client::terminal_create` checks `terminal-secrets-env/1` whenever `include_secrets` is `true` and refuses with `ClientError::CapabilityMissing` before sending a request to an older host that would silently ignore the field.
- **Authorization.** When `include_secrets` is `true`, `terminal.create` requires `Permission::HostAdmin` and explicitly refuses agent runs (`Principal::Run`, which otherwise holds `HostAdmin` under decision 0191) with `permission.denied`. Standard paired devices (`read` and `workspace` scopes) and agent runs continue to be allowed to open plain terminals (`include_secrets: false`).
- **Vault resolution and ADR 0097 boundary.** The server reads `Vault::environment_for(&workspace.project_id)` on the blocking pool. This injects only `global` and `project:<id>` owned and linked secrets, never `service:<id>` Marketplace tokens (decision 0097). If the vault is locked, has a name clash, or has an unreadable row, `terminal.create` fails with the typed vault error (`secret.vault_locked`, `secret.name_clash`, `secret.unreadable`) rather than silently starting without secrets.
- **Env name policy and precedence.** Matching the `core-agents` policy (`massorca_core_vault::is_dangerous_env_name` and `MASSORCA_*` prefix), any vault variable with a reserved or dangerous name is refused (`secret.reserved_name`), and any caller `env` entry with a dangerous name (`is_dangerous_env_name`) is refused (`request.invalid_params`) when `include_secrets` is `true`. Vault values are wrapped in `massorca_core_terminal::EnvValue` (`Zeroizing<String>`) and applied before the caller's `env`, so caller overrides win (case-insensitively on Windows).
- **`holds_secrets` mark.** When vault variables are injected (`!vault_vars.is_empty()`), the created terminal is marked `holds_secrets: true` for its entire lifetime (live and exited), so reduced-scope (`--standard`) paired devices cannot `attach`, `input`, or `resize` it (decision 0071). When the project and global scopes have no secrets, `holds_secrets` remains `false`.
- **CLI.** `massorca terminal create` gains `--with-secrets`, setting `include_secrets: true`, and `terminal show` / `terminal create` print `holds secrets: yes` when `holds_secrets` is `true`.

## Alternatives

- **Inject vault secrets into every plain terminal automatically.** Rejected because every plain terminal opened by a standard device or user would implicitly decrypt the vault, mark `holds_secrets: true`, and break reduced-scope terminal usage even when no secrets were requested.
- **Silently ignore a locked vault when `--with-secrets` is requested.** Rejected because the user explicitly asked for secrets and would otherwise run commands against missing credentials with no explanation.
- **Require `Permission::HostAdmin` on `terminal.create` for all callers.** Rejected because standard paired devices must remain able to open non-secret plain terminals.

## Consequences

- Plain terminals keep their existing behavior by default (`include_secrets: false`, `holds_secrets: false`).
- Users who pass `--with-secrets` get project and global vault secrets in their terminal shell while keeping the existing `holds_secrets` boundary against `--standard` devices and excluding `service:<id>` tokens.
- Adding `include_secrets` to `TerminalCreateParams` breaks internal Rust struct literals of `TerminalCreateParams`, which are updated across crates to default to `include_secrets: false`.
