# 0134: Remote port rules

Status: accepted, 2026-11-29.

## Context

REM-17 sets the rules for the ports a host reports: which ones, how many, and what a host that cannot read its sockets
says. Decision 0081 reads the listening sockets natively on each platform, and 0131 adds the URLs and forwards. REM-17
named three things the service did not do: an empty list on macOS, a netstat read on Windows, and a poll cadence it
gave no owner. The port 22 exclusion and the cap were not in the protocol either.

## Decision

- D1 Port 22 is never reported. It is the SSH server on most hosts rather than a dev server, so it is left out of
  `host.ports` and of `host ports`. The rule matches the port number on any terminal-owned listener.
- D2 At most 50 entries (`PORTS_LIMIT`). The cap is applied to the shared sample, after port 22 is excluded and in the
  answer's own order (terminal creation order, then port, address and pid), so the entries dropped are the last ones.
  `truncated` is true when more were listening. Per-call steps (the forwarded mark and URL redaction, 0131) never add or
  remove an entry, so every caller gets the same entries and the same flag; the cap therefore sits before them.
- D3 Wire. `truncated` is optional and omitted when false; an older host never sends it, and absence reads as false. No
  capability bump: old clients ignore the field.
- D4 Windows reads the IP Helper TCP table (`GetExtendedTcpTable`), not netstat. It names each owner pid in the same
  read, so no program is spawned per sample and no localized text is parsed.
- D5 macOS stays `unverifiable` (0081), not an empty list. An empty list says "no ports", which the service cannot
  claim while the socket table is unread.
- D6 The poll cadence (every 12 seconds, 30 while the port set is unchanged, parked while hidden) belongs to the client
  that polls. The host keeps no poll: it answers each call from a sample shared for one second. No client in this
  repository polls `host.ports` yet.

## Alternatives

- netstat on Windows: parses localized text and spawns a program on every sample.
- An empty list on macOS: simpler for clients, but it reports "no ports" for a host whose ports were never read.
- A global sort by port before the cap: a better ranking, but it changes the order every client already shows. A later
  decision may add it.
- Capping per caller: each caller would see a different list for the same host.

## Consequences

- `HostPorts` gains `truncated`; every in-repo literal of the struct sets it.
- A `sshd` a user runs in a terminal on port 22 is not listed.
- A client that shows `host.ports` should say when `truncated` is set, as `host ports` does.
- The cap counts sockets in terminal order, so an early terminal with many listeners can leave later terminals with no
  entries while they still read as verifiable; `truncated` is the only sign of that.
- `host forward` finds a port's printed URL through `host.ports`, so a forward to port 22 or to a port past the cap
  prints the guessed URL (`https://` for ports 443 and 8443, as the reference guesses, `http://` otherwise).
