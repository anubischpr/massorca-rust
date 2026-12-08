# 0253: Codex reset-credit spend CLI and RPC (`usage.codex_reset_credit`)

Status: accepted, 2026-12-08.

## Context

Inventory items `CLI-24` (`docs/inventory/cli.md`) and `ACC-11` (`docs/inventory/accounts-and-usage.md`) describe spending one earned Codex rate-limit reset credit from the CLI.

Previously:
- Decision [0154](0154-usage-source.md) (amendment of 2026-11-29) and decision [0176](0176-account-credential-access.md) read `rate_limit_reset_credits.available_count` from `GET https://chatgpt.com/backend-api/wham/usage` and exposed `reset_credits_available` in `AccountUsage`, with no spend RPC or CLI command.
- Decision [0156](0156-electron-profile-import.md) explicitly omits OpenCode and Devin data accounts from v1 import. Per Q6 scope ruling, OpenCode and Devin profile `select`/`rm` CLI commands remain deferred to v1.1 and are not implemented here.

## Decision

- **D1 Capability and method.** Add capability `usage-codex-reset-credit/1` (`capabilities::USAGE_CODEX_RESET_CREDIT`) and RPC method `usage.codex_reset_credit` (`usage::CODEX_RESET_CREDIT`) at `Permission::HostAdmin`. Clients check `usage-codex-reset-credit/1` before sending and refuse older hosts with `service.capability_missing`. All optional/new fields on `CodexResetCreditParams` (`account`, `confirm`, `dry_run`) and `CodexResetCreditResult` (`spent`, `dry_run`, `reset_credits_available`, `message`) carry `#[serde(default)]`.

- **D2 Mandatory confirmation and `--dry-run` preview.**
  - Spending a Codex reset credit is irreversible, so both the CLI (`--confirm`) and server (`confirm: true`) require explicit confirmation when not running in `--dry-run`.
  - Without `--confirm` (and without `--dry-run`), the CLI refuses immediately with `usage.confirmation_required` (`nothing was spent`) and the server refuses direct RPC calls with `request.invalid_params`, making zero vendor HTTP calls.
  - With `--dry-run` (`--preview`), the command resolves the target Codex account, verifies it is a signed-in `codex` account, reads the cached `reset_credits_available` if present, and returns `dry_run: true, spent: false` without contacting the vendor spend endpoint (even if `--confirm` is also passed).

- **D3 Target resolution and pre-checks.**
  - When `account` is provided, it must resolve to an existing `codex` account (`agent.account_not_found` if missing, `request.invalid_params` if another kind such as `claude`).
  - When `account` is omitted, the server resolves the active `codex` account (`agent.account_not_found` if none is active).
  - Signed-out accounts (`needs_sign_in` or `not_set_up`) are refused with `agent.credentials_invalid` before any network call.
  - Accounts whose cached `reset_credits_available` is `Some(0)` are refused with `request.invalid_params` before calling the vendor endpoint.

- **D4 Official vendor request and credential handling (decision [0176](0176-account-credential-access.md)).**
  - On confirmed spend, the server acquires the per-account `UsageBook` fetch gate and lends the account's credential via `Agents::with_account_credential("codex", account, url, ...)` to `POST https://chatgpt.com/backend-api/wham/rate-limit-reset-credits/consume` with `Authorization: Bearer <token>`, optional `ChatGPT-Account-Id`, `User-Agent: codex-cli`, `Content-Type: application/json`, and `{}` body.
  - HTTP transport disables proxies (`.proxy(None)`), disables redirects (`max_redirects(0)`), bounds response size to 1 MiB, enforces the 10-second timeout, and never logs or echoes tokens, account ids, or response bodies in errors or tracing.
  - In test builds (`cfg(any(test, feature = "test-hooks"))`), requests without a `vendor_endpoint::test_hooks::override_origin("codex", ...)` loopback override refuse before any network call.
  - On 2xx, `UsageBook` updates the cached `reset_credits_available` (from the response's `available_count` / `remaining` if present, or decrementing the cached count) and publishes `usage.changed` (`codex/<id>`).

- **D5 Run identity scoping (decision [0191](0191-run-identity-scoping.md)).**
  - `usage.codex_reset_credit` is registered at `Permission::HostAdmin` and listed in `HOST_WIDE` in `crates/server/src/permission/run_guard.rs`, so agent runs and non-admin paired devices are refused.

- **D6 CLI and scope.**
  - Add `massorca usage codex-reset-credit [--account <ID>] (--confirm | --dry-run)` under `UsageArgs` (`args_conflicts_with_subcommands = true`) so existing `massorca usage [--kind] [--account] [--refresh]` behavior stays unchanged.
  - Documented in `docs/cli.md` and verified in `command_coverage` and `usage_codex_credits` (loopback HTTP mock server tests; no real network calls or real credentials).

## Alternatives

- **Adding OpenCode/Devin account commands in the same unit:** Rejected per Q6 scope ruling; OpenCode and Devin profile `select`/`rm` remain deferred to v1.1.
- **Allowing `spend` without `--confirm` on interactive TTY:** Rejected so automation and CLI runs always fail safe without spending unless `--confirm` is explicitly passed.

## Consequences

- Operators can preview and spend Codex rate-limit reset credits from the CLI (`massorca usage codex-reset-credit`) locally or against a `host-admin` paired host via `--host`.
- Known gaps: OpenCode and Devin profile `select`/`rm` CLI commands (Q6, deferred to v1.1), live verification against a real ChatGPT/Codex backend account, and a desktop popover action button (`M-AC-01`/`D-AC-06`) remain outside this decision.
