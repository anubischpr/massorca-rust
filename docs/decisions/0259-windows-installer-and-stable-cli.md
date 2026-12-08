# 0259: Windows native installer and stable per-user CLI location

Status: accepted, 2026-12-08. Amends decisions 0077, 0088 (D6), and 0113.

## Context

Two platform items remained partial in `docs/inventory/coverage.md`:

- **PLAT-01 (Installable builds per OS):** Decision 0077 built an unpackaged `massorca-desktop-bundle-Windows` zip/directory in CI, with no native Windows installer.
- **PLAT-27 (CLI on PATH):** Decision 0088 (D6) pointed `%LOCALAPPDATA%\Programs\MassOrca\bin\massorca.cmd` at whichever `massorca.exe` ran `cli install`, leaving updates that move the binary dependent on `--repair-command` at service start (decision 0113).

Meanwhile, decision 0241 relocated Windows `terminal-host serve` into `<profile>/terminal-host/runtime/<version>-<hash8>/massorca.exe`, so live terminal hosts no longer lock the installed `massorca.exe`.

## Decision

- **Stable per-user Windows installation layout (`cli_install`):**
  - `%LOCALAPPDATA%\Programs\MassOrca\app\` holds the stable per-user binaries (`massorca.exe`, and when installed via the Windows installer, `massorca-desktop.exe` and `resources/`).
  - `%LOCALAPPDATA%\Programs\MassOrca\bin\massorca.cmd` invokes `%LOCALAPPDATA%\Programs\MassOrca\app\massorca.exe` with `%*`.
  - When `massorca cli install` runs on Windows from another path, it verifies the user PATH is readable (`cli.user_path_unreadable`) and `massorca.cmd` is not foreign (`cli.command_conflict`) before touching disk, then stages the running executable into `app\massorca.exe` (skipping the copy when already at `app\massorca.exe` or when the SHA-256 digest matches), writes `bin\massorca.cmd`, and appends `bin\` to `HKCU\Environment\Path` if absent.
  - **Live-service-safe binary swap:** When `app\massorca.exe` already exists with different bytes and may be mapped by a running background `massorca` service, `cli install` stages the replacement as a sibling `.massorca.<pid>.partial`, moves the incumbent aside to `.massorca.previous.<pid>-<n>.exe` (which Windows permits on mapped executables), renames the staged file into `app\massorca.exe`, and attempts best-effort cleanup of `.massorca.previous.*.exe` without interrupting the running service or ADR 0241-relocated `terminal-host` processes.
  - `massorca cli uninstall` removes `bin\massorca.cmd`, deletes `bin\` when empty, and removes `bin\` from `HKCU\Environment\Path` without deleting `app\massorca.exe`, so a running CLI uninstall or standalone `cli uninstall` does not break `massorca-desktop.exe` autostart or fail deleting its own image.
  - `massorca cli status` and `--repair-command` (decision 0113) preserve their `DifferentBinary`, `Stale`, `NotOnPath`, `NotInstalled`, and `Conflict` semantics.

- **Windows per-user Inno Setup installer (`packaging/windows/`):**
  - `packaging/windows/massorca.iss` compiles with Inno Setup 6 (`PrivilegesRequired=lowest`, `ArchitecturesAllowed=x64compatible`, `DefaultDirName={localappdata}\Programs\MassOrca\app`), requiring no administrator rights.
  - Packages `massorca.exe`, `massorca-desktop.exe`, and `resources/` (`massorca-linux-*`, `massorca-darwin-aarch64`).
  - Uses `CloseApplications=no` and `[Code]` `CurStepChanged` rename-aside (`MoveAsideIfLocked`) so installer upgrades do not terminate a running `massorca` service or relocated `terminal-host`.
  - Registers the CLI on user PATH via a default-checked task running `"{app}\massorca.exe" cli install`, and cleans it up in `[UninstallRun]` via `"{app}\massorca.exe" cli uninstall` before removing `{app}` files and shortcuts.
  - `packaging/windows/build-installer.ps1` validates inputs, prepares the staging tree, and supports `-DryRun` when `iscc.exe` is unavailable locally.

- **CI packaging job (`.github/workflows/ci.yml`):**
  - A `windows-installer` job on `windows-latest` consumes the verified `massorca-desktop-bundle-Windows` artifact, builds `massorca.exe` in release mode, installs Inno Setup 6, builds `massorca-windows-setup.exe` via `build-installer.ps1`, and uploads it as `massorca-windows-installer`.

- **Deferred to v1.1 (Q3):**
  - macOS (`.dmg`/`.zip`) and Linux (`.AppImage`/`.deb`/`.rpm`) native installers and Authenticode / notarization digital signing remain deferred to v1.1.

## Alternatives

- **WiX / MSI per-machine installer:** Requires elevation (`Program Files`), edits machine-wide PATH, and makes per-user `HKCU\Environment\Path` and unprivileged installs awkward.
- **NSIS with Restart Manager termination:** Closing running processes during upgrades would terminate background services or require service-stop orchestration, whereas rename-aside plus ADR 0241 `terminal-host` relocation keeps active sessions alive.

## Consequences

- Windows users install MassOrca per-user with Start Menu integration and a stable `massorca` command at `%LOCALAPPDATA%\Programs\MassOrca\bin\massorca.cmd` backed by `%LOCALAPPDATA%\Programs\MassOrca\app\massorca.exe`.
- Upgrading via `massorca cli install` or `massorca-windows-setup.exe` leaves running ADR 0241 `terminal-host` processes and running background services intact until natural restart.
- The installer remains unsigned until v1.1 signing infrastructure is added.
