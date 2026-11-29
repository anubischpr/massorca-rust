# PortsPopover

## Purpose

Shows the listening ports of the active workspace's terminals and lets the user forward a remote port to this PC or open it. It joins what pv96 split in two (the status-bar ports popover and the SSH "Ports" tab with Forwarded and Detected sections) into one list, where a row's forwarded state is part of the row.

Inventory IDs: D-SH-05 (status bar, ports item), REM-16 (manual port forwards), REM-17 (remote port detection and advertised URLs). Platform: desktop. Android shows no ports in v1. Rulings: A105 (2026-11-29). Artboard: `artboards/sh-ports-popover.dc.html`.

## Where it shows

- The status bar ports item ("2 ports", "No ports", D-SH-05) opens this popover. The popover opens upward from the item and aligns its trailing edge with the item. It is the only place ports are listed. There is no sidebar tab and no ports section on the workspace card.
- Scope: the active workspace. Rows come from `host.ports` entries whose `workspace_id` is the active workspace. Ports of other workspaces on the same host are not listed; switching workspace changes the list.
- The status bar count is the number of rows, after merging (see Rows). On an `unverifiable` host the item reads "Ports unknown", never "No ports".
- Local and remote workspaces use the same popover. On a local workspace (host This PC) no row forwards: the port is already on this PC.

## Anatomy

| Part | Tokens | Size |
|---|---|---|
| Container | `surface.overlay`, `border.default`, `shadow.e2`, `radius.lg` | width `layout.popover.width.lg` (360 px), padding `space.1` around the list |
| Header | title "Ports" `body-strong` `text.primary`; host name in `caption` `text.secondary` ("on build-box"); trailing compact IconButton (plus) "Forward a port…", remote only | height 32 px, padding `space.2` horizontal |
| Row | ListRow two-line | `size.row.two-line` (44 px) |
| Row line 1 | port as ":3000" in `mono` `text.primary` with `font-variant-numeric: tabular-nums`; `space.2`; process name in `body-sm` `text.secondary`, or "PID 4812" when the name is empty | 20 px |
| Row line 2 | the URL in `mono-sm` `text.tertiary`, truncated in the middle; for a forwarded row, the local URL | 16 px |
| Forwarded badge | Badge tag variant (neutral) "Forwarded", with a 6 px `status.success.solid` dot in place of its icon; when the local port differs, "Forwarded to :51234" | `size.tag.height` (20 px), on line 1 after the process name |
| Row actions | trailing; see Actions | compact IconButton 24 px, or Button small |
| Notes | `caption` `text.tertiary`, padding `space.2`, above the footer | one line, wraps |
| Footer | `border.subtle` 1 px line above; "Checked 10 s ago" `caption` `text.tertiary` | height 28 px |

The list scrolls inside the popover after 8 rows (max height 8 × 44 px plus header, notes and footer). Rows sort by port, ascending.

## Rows

- One row per `pid` and `port`. A process listening on IPv4 and IPv6 returns two entries; they merge into one row (host-stats.md).
- Line 2 shows `url` as the host reports it. A printed URL (`url_printed`) shows its path ("http://localhost:3000/app"). A guessed one shows "http://localhost:3000". The two look the same apart from the path; the row's tooltip on line 2 says "Printed by the terminal" or "Guessed from the port".
- Forwarded row (`forwarded` true, and this device holds the forward): line 2 shows the local URL, which is the printed URL with its host and port replaced by the local listener ("http://localhost:51234/app"), plus the Forwarded badge.
- A forward this device opened for a port that is no longer listed stays as a row with line 1 in `text.tertiary`, the process "Not listening", and its Stop action. It goes when the user stops it.
- A forward held by another device is not this device's to use (0131 D1): the row shows no badge and offers Forward as usual.

## Actions

| Row | Shown actions (trailing) | Row menu (IconButton "More actions", on hover or focus) |
|---|---|---|
| Remote, not forwarded | Button small secondary "Forward" | "Forward to another local port…", "Copy host URL" |
| Remote, forwarded | IconButton external-link "Open in browser", IconButton x "Stop forward" | "Copy local URL", "Copy host URL" |
| Local workspace | IconButton external-link "Open in browser" | "Copy URL" |
| Not listening (own forward) | IconButton x "Stop forward" | none |

- "Forward" opens a forward on the same local port. If that port is busy on this PC, it uses a free port and shows a toast: "Port 3000 is busy on this PC. Forwarded to localhost:51234." The row then shows "Forwarded to :51234".
- "Forward to another local port…" and the header's "Forward a port…" open a small dialog: "Forward a port", fields "Port on build-box" and "Local port (optional)", buttons "Forward" and "Cancel". The validation copy follows pv96: "Port must be 1–65535". A server answer of `forward.target_not_loopback` reads "Only ports listening on the host's own address can be forwarded."; `forward.connect_failed` reads "Nothing is listening on port 3000 on build-box."; `forward.limit` reads "This connection already has 16 forwards. Stop one first.".
- Open in browser opens the local URL (forwarded) or the URL (local workspace) in the system browser.
- Forwards are saved per host (REM-16, desktop part of 0131 D6). When the connection comes back they are reopened, and a reopened forward that fails shows a toast with the same error copy.
- Hover reveals the actions. Keyboard focus on a row reveals them too, and Tab moves through them. The Forward button is always visible on a not-forwarded row, so the main action never hides.

## States

| State | What shows |
|---|---|
| Default | Header, rows, footer "Checked 10 s ago". |
| Loading (first read) | Header, three Skeleton two-line rows, no footer text. |
| Empty | "No ports listening" in `body-sm` `text.primary`, then "Ports opened by this workspace's terminals show here." in `caption` `text.tertiary`. On a remote host, a link "Forward a port…" (`accent.fg`) below. Footer "Checked …". |
| Unverifiable (`unverifiable`, macOS) | Status item "Ports unknown". In the popover: "Ports can't be read on this host" in `body-sm` `text.primary`, then "macOS does not let MassOrca list the ports of these terminals. You can still forward a port by number." in `caption` `text.secondary`, then the Button small "Forward a port…". Own forwards still show as rows, above the message, with the process "Process unknown". |
| Partial (a terminal is `partial` or `unverifiable` while the host is not) | Rows as read, plus a note: "Some terminals could not be read, so ports may be missing." |
| Truncated (`truncated`: the host lists at most 50) | Rows as returned, plus a note: "Showing the first 50 ports." The status item reads "50+ ports". |
| No forward permission (device without `host-admin`, 0131 D4) | Forward is disabled with the tooltip "This device can't forward ports. It was paired with limited access." |
| Disconnected host | Last known rows with line 1 in `text.tertiary`, no actions, footer "Last known state, 5 min ago". Forwards end with the connection (0131 D1); their badges go and they reopen on reconnect. |
| Error (the read failed) | Last known rows kept, plus a row with octagon-alert 12 px, `space.1`, "Could not read ports. Showing the last list." in `body-sm` `status.danger.fg`. |

## Terminal URLs and forwards

A URL the user clicks in a terminal (the terminal's link provider) is matched like this:

1. The workspace is local: open the URL as printed.
2. The workspace is remote and the URL's host is loopback or wildcard (`localhost`, 127.0.0.0/8, `::1`, `0.0.0.0`, `::`), with port P. This is the same set `host.ports` uses (0131 D10).
   - This device holds an open forward to P: open the URL with its host and port replaced by the local listener, keeping its path, query and fragment. The user clicked it in their own terminal, so the query is theirs to send. The link's hover tooltip reads "Open through forward on localhost:51234".
   - No forward: a small confirm popover at the link: "Port 3000 is on build-box. Forward it to open it on this PC?", with buttons "Forward and open" (primary) and "Cancel". Forwarding follows the Forward rules above, then opens the local URL. Nothing forwards on its own: pv96 has no auto-forward, and a forward is host-level exposure (0131 D4).
   - A device without forward permission gets the confirm text "Port 3000 is on build-box, and this device can't forward ports." with only "Close".
3. Any other host opens as printed.

Ctrl+click (Cmd+click on macOS) is the terminal's existing link gesture; this rule changes only the URL that opens.

## Accessibility

The popover is a dialog named "Ports on build-box". The list is a list; each row is a listitem named "Port 3000, node, forwarded to localhost:3000". Actions have their visible or tooltip names. A new forward and a failed forward are announced through their toasts.

## GPUI notes

The popover uses the shared Popover anchored to the status item, placed above it. Rows reuse ListRow two-line with a trailing actions slot. Middle truncation of the URL is a text layout helper (keep the scheme and host, cut the path). The terminal confirm is a Popover anchored to the link's text range.

## Token gaps and open points

Token gaps: none.

Open points:
- `truncated` is not in `HostPorts` on main yet (`crates/protocol/src/methods/host.rs`). The truncated state is drawn for when the host adds it with the 50-port limit.
- pv96's "Stop Process" action is left out: stopping a process on a remote host is not part of REM-16 or REM-17.
