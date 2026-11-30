# 0138: Saved port forwards per host

Status: accepted, 2026-11-30.

## Context

REM-16 asks for port forwards that a user saves per host: a forward is listed with its host, removed explicitly, and
restored when the host connects again. Decision 0131 built the forward itself, a foreground `host forward` that lasts as
long as its command, and left saving and restoring to the desktop (its D6). This decision builds the store, the restore
and a command line entry point in the client, so the desktop can run the same code for its part.

The reference keeps a `portForwards` list on each SSH target, restores it on connect and reconnect, and reports a forward
that cannot be restored with its reason. A forward that cannot be restored stays saved.

## Decision

- **D1 Storage.** A host's forwards live in `<profile>/hosts/<name>/forwards.json`, beside its `route.json` (0133). The
  file holds `{"forwards":[{"local":3000,"remote":3000}]}`, in the order they were added; a file without the key holds
  none. The host record does not change, so older builds and every `HostRecord` literal keep working. Removing a host
  deletes its folder, so its forwards go with it. Nothing is stored on the host and no migration is needed.
- **D2 Shape.** A saved forward is a loopback port on this computer carried to a loopback port on the host (0131 D5).
  Both ports are fixed and above 0: a restored forward must keep its local port, so "any free port" cannot be saved.
  A host saves one forward per local port. Adding a second is refused with `forward.exists`; removing a port the host
  does not save is refused with `forward.not_saved`. A local port below 1024 is saved as given, but on most systems binding
  it needs privileges, so a restore reports it `failed` with `forward.local_bind_failed`; a port above 1023 avoids that.
- **D3 Restore.** `host saved-forward restore NAME` keeps a `LiveHost` to the host, so connecting and reconnecting use
  the network backoff of REM-07. Each time the host is connected it opens every saved forward: it binds the local port
  on `127.0.0.1`, asks the host for the forward (`host.forward`, 0131), and carries connections as `host forward` does.
  Each state change is reported:
  - `active`: listening, and the host accepted the forward. The host's port is dialled per connection (0131 D5), so it
    is not probed when the forward opens.
  - `port_in_use`: another program holds the local port. Nothing is bound and the forward stays saved.
  - `failed` with a code and message: the host cannot forward or refused it, or the forward ended. A service older than
    `port-forward/1` gives `service.capability_missing` and nothing is sent (0131 D3). The forward stays saved and opens
    again at the next connection.
  - `waiting`: the host is not connected. Losing the connection ends every forward of that host, and each one is listed
    as waiting until the host connects again.
  - `stopped`: Ctrl+C ended the restore. A stop while a forward is still opening cancels that open, so every forward is
    reported `stopped` and its local port is freed.
  The saved list is read again at each connection, so a forward saved or removed meanwhile applies from the next one.
  Each entry is checked when the list is read: a local port of 0, or a local port an earlier entry already uses, is never
  opened. The restore reports it `failed` with `forward.invalid`, and the file keeps it. Only the first read of the list is
  fatal; a read that fails later keeps the list the restore had and reports `failed` with `forward.saved_unreadable` once.
  A host that refuses this device, or whose key changed, ends the restore with that error (REM-04).
- **D4 Entry point.** `massorca host saved-forward add|ls|rm|restore NAME`, with `--json`. `add` takes `--local` and
  `--remote`, and `rm` takes `--local`. `add`, `ls` and `rm` make no connection. `restore` runs until Ctrl+C and prints
  one line, or one JSON document, per state change. It needs host-admin on the host, as `host forward` does (0131 D4).
- **D5 Naming.** The group is `saved-forward`, not `host forward add|ls|rm`. `host forward NAME PORT` (0131) takes the
  host name positionally, so a subcommand named `add`, `ls`, `rm` or `restore` would make a host of that name impossible
  to forward to with the existing form.
- **D6 Capability.** No new capability or method. Restore uses `port-forward/1` and `binary-frames/1`, as 0131 does.
- **D7 Where it runs.** Saved forwards are open only while a `restore` runs. This build starts no process of its own.
  The desktop already keeps one link per paired host (REM-07) and can run the same engine, `restore_saved_forwards`, for
  its part of REM-16, with its own store for the forwards. The desktop UI is not part of this decision.

## Alternatives

- **Saved on the host.** The host could restore forwards for a client that is away, but it would need a store, a
  capability and a process that starts on its own, and the listener would sit on the client's machine, not the host's.
  Rejected.
- **A table in core-store with a migration.** A new schema step on the shared store, under the frozen migration list,
  for data that lives beside the host's other files. Rejected.
- **Local port 0 for saved forwards.** The reference allows a free port and reports the bound one. Each restore would
  then bind a different port, so the saved forward would not survive a restart. Rejected: the user picks the port.
- **A background process for the CLI.** A second long-running process beside the service, with its own lifecycle.
  Rejected for this row: the desktop is the long-running client.

## Consequences

- REM-16 is built for the command line; the desktop UI and its store follow the same engine.
- `forwards.json` is read by this build only. Older builds ignore it.
- `host forward NAME PORT` (0131) keeps its syntax and behaviour.
- A saved forward is open only while `host saved-forward restore` runs, which the user has to start.
- The restore engine, its accept loop and the saved-forward types exist only with the `local` feature, so the phone
  build carries none of them.
