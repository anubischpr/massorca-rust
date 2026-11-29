# 0155: Reinstall a host program with its vendor commands

Status: accepted, 2026-11-28. Covers the reinstall part of SKL-30, on top of host programs (0151) and the run log (0100).

## Context

A tool package installed Git, GitHub CLI or Node.js, and an agent package installed its CLI (Claude Code, Codex,
Antigravity, Gentle Shell). A broken or stale program has to be installed again with the vendor's own commands.
Removing the package and installing it again would also delete its data, accounts and kept version (0100, 0151), so a
reinstall does not go through removal.

## Decision

- **Review.** `extensions.program_reinstall_review { id, program }` returns the uninstall command, the install command and
  the verify command for this OS, the binary, and a consent fingerprint. It changes nothing. As for an update (0151), it
  is refused with `extension.program_reinstall_refused` when this package did not install the program, when this OS has
  no uninstall command and no over-install (below), or when the install step is manual, which MassOrca never runs.
- **Run.** `extensions.program_reinstall { id, program, consent }` runs the uninstall command, then the install command,
  then the verify command. A program with `over_install` runs no uninstall: it runs the install command over the existing
  install, then the verify command. It refuses without the fingerprint (`extension.consent_required`,
  `extension.consent_mismatch`). Every allowlist is checked before the first command runs. A failed step stops the rest
  and is named (`extension.program_reinstall_failed`). A failed install after an uninstall says the program may be
  missing; a failed over-install says the existing install is unchanged.
- **Over-install.** The review sets `over_install` when the package's update command for this OS is the same command as
  its install command. That is the vendor's installer run over the existing install, which keeps the data of a program
  whose uninstall would lose it. The flag is part of the consent fingerprint.
- **Keeps user data.** Only the vendor commands run. The package files, `data/<id>/`, the lock entry, settings, secrets,
  connections, agent credential homes and the kept version stay as they are. On success the lock records the install
  command and its exit code as the program's installer.
- **Run log.** A reinstall adds a `reinstall` run (0100) and moves no version. `kept_version` skips reinstall runs, so a
  rollback after a reinstall still restores the version the last update replaced.
- **Capability and access.** Capability `extensions-reinstall/1`. The review is read-only. The run needs host
  administration, and an agent run is refused, as for an update.
- **CLI.** `massorca extension reinstall <id> [program] [--yes] [--consent FINGERPRINT]`. Without `--yes` or `--consent`
  it prints the commands and fails with `extension.consent_required`. The program may be left out when the package names
  exactly one.

## Coordinator decisions (SKL-30 follow-up)

1. **Edit surface.** `packages/agents/**` is in scope, for the Antigravity and Gentle Shell manifests. `crates/ext-package/**`
   is not, so the manifest schema is unchanged.
2. **Antigravity uninstall.** The vendor has no uninstaller. Its getting-started page
   (`https://antigravity.google/docs/getting-started?tab=cli`) and both installer scripts (`install.sh`, `install.ps1`)
   describe no uninstall mode. The only removal the vendor shows is the manual hint its installers print when the binary
   already exists: `rm "$BINARY_PATH"` in `install.sh`, and `Remove-Item "$binaryPath" -Force` in `install.ps1`. The
   manifest declares that same removal at the installer's known paths: `%LOCALAPPDATA%\agy\bin\agy.exe` on Windows, and
   `~/.local/bin/agy` on macOS and Linux. It removes that binary only. No launcher file is written at a documented path, so
   none is removed. The `agy install` step configures the shell, but the vendor documents what it writes; the uninstall
   leaves that configuration, and the user's data and config, in place. `crates/core-extensions/tests/extensions/vendor_commands.rs`
   runs the declared command with a fake home and checks that the binary goes and the config stays.
3. **Gentle Shell.** Its docs (`docs/readme-reference.md`, `docs/gentle-shell-uninstall.md`) list three flags for
   `self-uninstall`: `--dry-run`, `--yes` and `--include-shared`. None keeps the isolated home (`~/.gentle-shell/agent`)
   or the launcher config (`~/.gentle-shell/config.json`); both are on the removal list, and the isolated home holds the
   sign-ins, chats and settings of its sessions. So a reinstall never runs `self-uninstall`. The manifest declares an
   `update` that is its installer, `npm install -g gentle-pi`, on every system, and a reinstall runs it over the existing
   install (`over_install`). The same path applies to any program whose uninstall would lose data. In the catalogue only
   Gentle Shell qualifies: Claude Code and Codex (`npm uninstall -g`), and Git, GitHub CLI and Node.js (`winget`, `brew`),
   keep the uninstall-then-install path, which keeps their user config. Remaining: an explicit manifest field would be
   clearer than comparing the update and install commands; it needs `crates/ext-package/**` in the surface.
   Its removal does not run `self-uninstall` either (decision 6).
4. **kept_version.** A `reinstall` run is skipped when the kept version is looked up
   (`crates/desktop/src/model/marketplace/run_log.rs`). Remaining, not changed here: `program_update` logs an `update` run
   with from equal to to, so `kept_version` can offer a rollback to the current version after a program update.
5. **Build.** Checks run in one batched background script on the shared `target-usage` directory; a third build folder is
   not allowed. Only the changed crates are built and tested (`-p`), and clippy runs with `-p` only.
6. **Gentle Shell removal keeps user data.** The row says "keeping user data", so removing the package runs
   `npm uninstall -g gentle-pi`, which removes the program only. It never runs `self-uninstall`, which deletes the
   isolated home and the launcher config by default, with no flag to keep them. This replaces the removal 0164 set.
   The isolated home (`~/.gentle-shell/agent`) and the launcher config (`~/.gentle-shell/config.json`) stay in place.
   The test `crates/cli/tests/extension_gentle_shell_removal.rs` checks the command, and that is the proof: the fake npm
   never touches a home folder, so a file check could not fail.
7. **Marketplace reinstall button: out of scope.** The desktop session owns the Marketplace UI and makes that call. The CLI
   is this row's entry point.
8. **Stored uninstalls and busy agents.** A vendor's `self-uninstall` never runs, whether a manifest declares it or a
   folder an older build stored: `uninstall_refusal` refuses it on install, on reinstall and on removal. An uninstall
   starts an allowlisted program only, never the CLI's own binary. A reinstall refuses a built-in install that is older
   than this build until `refresh_builtins` brings it up to date, and it waits for the guards a removal waits for.

## Remaining work

- The npm 6 preuninstall note from the review of #492; not changed here.
- The same-version repair note from the review of #492: a program update that installs the same version (decision 4).

## Alternatives

- Remove the package and install it again. Rejected: removal deletes the data and accounts (0151), and the install review
  would be checked against a plan that changes once the uninstall has run.
- Reinstall a program MassOrca did not install. Rejected, as for updates (0151).
- A manifest field for the over-install mode. Deferred: it needs `crates/ext-package/**` in the surface (decision 3).

## Consequences

- A reinstall runs the manifest's uninstall and install commands, so a package whose uninstall deletes user data would
  reinstall with that loss. The over-install path avoids that for Gentle Shell, and its removal keeps its home and config
  (decision 6).
- Gentle Shell's `update` makes program update available for it, as an install over the existing install.
- Antigravity has no vendor uninstaller. Its uninstall removes the one binary its installer wrote, following the vendor's
  own manual hint.
- The wire change is additive: two methods, one capability, one run action, and an `over_install` field on the review and
  the result. An older host answers `method.not_found`. An older client shows a `reinstall` run as "Other change" and does
  not count it as a kept version.
- An older build cannot read a run log that holds a `reinstall` run. It reads the log as empty, and its next run rewrites
  the file, so downgrading loses the history.
- The Marketplace does not offer reinstall. That is out of scope for this row (decision 7); the CLI is the entry point.
