# 0220: macOS hosts run massorca as a per-user LaunchAgent

Status: proposed, 2026-12-01, pending the owner's review and an install on a real Mac. `massorca host add-ssh` installs the
service on a macOS arm64 SSH host as a LaunchAgent in the user's own `gui/<uid>` domain, the way it installs a systemd
user unit on Linux (decision 0044). It is the macOS part of REM-23.

## Context

Until this decision a macOS host was probed (`uname -sm`), its arm64 Mach-O program was checked, and then the install
was refused with "not available yet" (REM-23, first macOS step). The service has to start when the user logs in and
restart after a failure, as the Linux unit does (decision 0045).

The REM-23 spike (`.github/workflows/macos-ssh-spike.yml`) tried both launchd domains over SSH with a throwaway agent.
Its finding: bootstrapping into `user/<uid>` fails on recent macOS with `Bootstrap failed: 5: Input/output error`, so
the install uses `gui/<uid>`.

## Decision

- **Domain.** The agent is loaded only into `gui/$(id -u)`. `user/<uid>` is never used. There is no LaunchDaemon, no
  `sudo`, and nothing under `/Library`. A system daemon would run outside the user's session and need root.
- **Layout.** The Linux layout, with `~/.massorca/bin/massorca` and `~/.massorca/home`. The property list is
  `~/Library/LaunchAgents/dev.massorca.service.plist`, with the label `dev.massorca.service`.
- **Start and restart.** `RunAtLoad`, and `KeepAlive` on a failed exit with `ThrottleInterval` 5, mirroring the unit's
  `Restart=on-failure` and `RestartSec=5`. The program is `massorca service run --listen <address> --log-stderr`,
  started by `/bin/sh`, which sets `MASSORCA_HOME` and replaces itself with massorca, so launchd supervises massorca
  itself.
- **Logs.** Standard error goes to `~/.massorca/service.log`. Without that, launchd discards the service's output.
- **No desktop session, no install.** The `gui/<uid>` domain exists only while the user is logged in at the Mac's
  desktop. When `launchctl print "gui/$(id -u)"` fails, the install is refused with `host.macos_no_gui_session`
  (exit 1) before anything is uploaded. The message says to log in at the desktop and that MassOrca does not install
  a system daemon.
- **Install and upgrade.** Upload the program, write the property list, then, when
  `launchctl print "gui/$(id -u)/dev.massorca.service"` shows the agent loaded, `launchctl bootout` it. The install then
  probes until launchd reports the agent unloaded, for at most five seconds; if it is still loaded after that, the
  install stops before loading the agent again. `launchctl bootstrap` loads it, and `RunAtLoad` starts it, so no
  kickstart follows. The wait and the pairing offer are the Linux steps.
- **Uninstall.** `host remove` with the SSH uninstall boots the agent out when it is loaded, removes the property list,
  then removes `~/.massorca`. The host's OS is probed first, as the install does. `host remove --uninstall` now probes
  `uname -sm` first on every host, so an unrecognised host is refused where it used to go through.
- **x86_64 macOS stays refused.** There is no x86_64 build of the program.

## Consequences

- The service runs only while the user is logged in. A Mac that restarts and waits at the login window runs nothing
  until someone logs in. That is the price of not installing a root-owned daemon.
- The agent sets no `PATH` of its own, so it gets the one launchd gives it. Programs outside that `PATH`, such as those
  under `/opt/homebrew/bin`, may not be found by the service. This is not checked on a Mac.
- `host self-test` prints a log command that tries `journalctl --user` first and falls back to the last lines of
  `~/.massorca/service.log`, which is the one that works on a Mac.
- `service.log` grows without rotation.
- The install path is covered by tests against a scripted shell and a fake ssh. No Mac has run it yet.

## Unproven

Not yet checked on a real Mac:

- `launchctl bootstrap` over SSH into `gui/<uid>`, with the owner logged in at the desktop, and that `RunAtLoad` starts
  the agent without a kickstart.
- How long launchd takes to unload the agent after `bootout`; the install allows five seconds.
- That `launchctl print "gui/$(id -u)"` exits non-zero without a desktop session, and zero with one.
- That launchd gives the agent's `/bin/sh` a `HOME`, which every path in the property list relies on.
- The `PATH` the agent gets, and whether tools such as `git` resolve under it.
- The restart after a crash, and the five-second throttle.
- The poll loop that waits for the service, under the Mac's login shell (zsh).

References: REM-23 (`docs/inventory/remote-hosts.md`), decision 0044 (SSH bootstrap), decision 0045 (systemd unit).
