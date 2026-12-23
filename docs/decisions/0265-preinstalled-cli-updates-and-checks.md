# 0265: Pre-installed CLI updates and version check metadata

Status: accepted, 2026-12-21. Amends decision 0151 by lifting the refusal to update pre-installed host CLIs while
keeping the uninstall refusal unchanged, and adds structured version-check metadata and active-session guards.

## Context

Decision 0151 restricted `extensions.program_update_review` and `extensions.program_update` to programs that MassOrca
itself installed (`installed_by_package == true`). In practice, most people already have Claude Code, Codex,
Antigravity, Gentle Shell, Git, GitHub CLI, or Node.js installed on their host before installing MassOrca — or have
built-in agent packages registered via `adopt_builtin_agents` (decision 0063), which leaves `entry.cli` empty.

Under 0151:

- Pre-installed tools and agents could not be updated from MassOrca at all (`extension.program_update_refused`).
- Built-in agent manifests had no `update` commands for `claude`, `codex`, or `antigravity`, and no structured metadata
  describing where to check for the latest upstream version.
- `update_program` did not invoke `run_guards`, so updating an agent CLI could overwrite a binary in use by a live
  session.
- `update_program` logged `RunAction::Update` with `from_version = Some(version)`, which caused clients reading the
  run log to treat a CLI update as a package rollback target even though no package files changed.

## Decision

- **D1 Allow updating pre-installed CLIs with provenance review.** `review_program_update` no longer refuses when
  `installed_by_package` is `false`. For adopted built-in agents whose lockfile `cli` list is empty, it falls back to
  `manifest.cli_of(program)`. When `installed_by_package` is `false`, the review verifies that the binary resolves on
  `PATH` (`resolver.resolve(&cli.binary).is_some()`); a binary that is neither installed by the package nor present on
  the host is still refused with `extension.program_update_refused`.
- **D2 Bind consent to provenance.** `ProgramUpdateReview` exposes `installed_by_package: bool`, and the consent
  fingerprint (`massorca.program-update/2`) hashes `installed_by_package` alongside the package, version, program,
  update command, and verify command. The UI can therefore inform the user when a CLI was pre-installed outside
  MassOrca, and a consent token cannot be replayed across provenance changes.
- **D3 Keep pre-installed uninstall refusal unchanged.** Removing a package with `uninstall_cli: true` still leaves
  pre-installed CLIs alone (`CliAction::LeftAlone`). Allowing an in-place upgrade does not transfer uninstall ownership
  to MassOrca.
- **D4 Structured `updateSource` metadata.** `AgentCli` gains an optional camelCase `updateSource` field
  (`UpdateSource`: `npm`, `github_release`, `winget`, `node_lts`), validated by `massorca-ext-package` and treated as a
  vendor-managed declaration in `declares_vendor_commands` so only the built-in catalogue may declare it. `CliSpec`
  exposes `updateSource` and fixes `sourceChecked` serialization to match the wire protocol.
- **D5 Built-in agent and tool update commands.** Built-in manifests for `claude`, `codex`, `antigravity`,
  `gentle-shell`, `git`, `gh`, and `node` declare `verify` (`["<bin>", "--version"]`), per-OS `update` commands using
  allowlisted vendor programs (including `agy` for `["agy", "update"]`), and `updateSource` metadata where an upstream
  version feed exists.
- **D6 Active-session guard and safe run logging.** `update_program` calls `run_guards(id)` under the change lock
  before marking the package busy or running any vendor command, matching `reinstall_program` (decision 0155). The run
  log continues to use `RunAction::Update` (avoiding a wire enum change) with `from_version: None, to_version: None` so
  CLI updates never create a bogus package rollback target.

## Alternatives

- Keep refusing pre-installed CLI updates and ask users to run vendor commands manually. Rejected: almost every adopted
  agent and pre-installed developer tool hits this path, making Marketplace updates unusable for existing setups.
- Add a new `RunAction::ProgramUpdate` variant immediately. Rejected: server and desktop match `RunAction`
  exhaustively; keeping `RunAction::Update` with empty versions avoids a breaking wire change while preventing bogus
  rollbacks.
- Allow third-party packages to declare `updateSource`. Rejected: an untrusted manifest could point version checks at
  arbitrary packages or repositories; keeping `updateSource` under `declares_vendor_commands` preserves the built-in
  boundary of 0062.

## Consequences

- Users can update pre-installed tools and adopted agent CLIs from MassOrca after explicit review showing provenance,
  while uninstall remains safe (`LeftAlone`) for pre-installed binaries.
- Existing `massorca.program-update/1` consent fingerprints are invalidated by the bump to `/2`; because reviews are
  ephemeral per confirmation dialog, no persisted state is broken.
- Updating an agent CLI while a session of that agent is active is rejected with the guard's busy error instead of
  racing with the running process.
