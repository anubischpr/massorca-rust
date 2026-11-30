# ShortcutList

## Purpose

One list of the keys and commands the user can use, opened from the status bar and with a shortcut. It replaces the key hint row the start page used to draw under the composer (A108, owner 2026-11-29). It is a view of the one shortcut table the desktop builds: the same table drives the key bindings, this list, the menus' key caps and Settings, Keyboard shortcuts (D-ST-04, SET-11). A binding changed in Settings shows here as changed.

Inventory IDs: D-SH-05 (status bar item), SET-11 (shortcut catalogue). Platform: desktop. Rulings: A108 (2026-11-29). Artboard: `artboards/sh-composer-mentions.dc.html` (last cases).

## Where it opens

- The status bar's Keyboard shortcuts item (StatusBar.md), the last item on the right: `keyboard` icon 12 px, no text. A click, or Enter or Space on the focused item, opens the popover upward, trailing edge aligned with the item, as the Ports popover (A105).
- The shortcut `Mod+/` (Ctrl+/ on Windows and Linux, Cmd+/ on macOS) opens the same popover from anywhere in the window, and closes it when it is open.
- In a terminal with focus on Windows and Linux, Ctrl+/ goes to the terminal: it is the same key as Ctrl+_ (byte 0x1F), which shells and agent CLIs use for undo. There, `Ctrl+Shift+/` opens the popover, following the palette's rule (X29, P12). On macOS Cmd+/ never reaches the terminal, so it works everywhere.
- F1 is not used: on most laptop keyboards it needs Fn, and some terminal programs use it for their own help.
- The command palette (D-CP-01) lists "Show keyboard shortcuts" with the same key cap.

## Anatomy

| Part | Tokens | Size |
|---|---|---|
| Container | `surface.overlay`, `border.default`, `shadow.e2`, `radius.lg` | width `layout.popover.width.lg` (360 px), padding `space.1`; height follows content up to 480 px, then the list scrolls |
| Header | "Keyboard shortcuts" in `body-strong` `text.primary` | height 32 px, padding `space.2` horizontal |
| Search | SearchField, compact, placeholder "Search shortcuts", focused on open | `space.1` below the header |
| Group header | overline in `caption` uppercase `text.tertiary` | height 24 px, padding `space.2` |
| Row | the action in `body-sm` `text.primary` at the start; its key caps (Kbd) at the trailing edge, in the user's platform form | height `size.control.default` (28 px), padding `space.2` |
| Footer | `border.subtle` line above; link "Customize in Settings" (`body-sm` `accent.fg`), opens D-ST-04 | height 28 px |

Rows are read-only: a row is not a command button. Matched characters in a search use `match.bg`.

## Content and order

1. **Composer**: Send (Enter), New line (Shift+Enter), Send from any line (`Mod+Enter`), Mention an agent, file or session (@), Agent commands (/), Previous message (Up in an empty composer), Choose model (`Mod+Shift+M`), Stop the agent (Escape twice). When the setting "Enter inserts a new line" is on, the first rows follow it.
2. **Agent commands**: the `/` commands of the agent in the focused session, as the `/` menu lists them (name and description, no key caps). With no session focused, one line: "Type / in a session's composer to see its agent's commands." in `caption` `text.tertiary`.
3. **General**: Command palette (`Mod+K`), Quick open (`Mod+P`), Settings (`Mod+,`), Keyboard shortcuts (`Mod+/`), Next and previous region (F6, Shift+F6).
4. Then every other group of the shortcut table (Terminal, Work panel, Diff, Browser, Navigation), in the table's order.

Search filters every group by action name and key; a group with no match hides. No match: "No shortcuts match "xyz"" in `body-sm` `text.secondary`.

## States

| State | What shows |
|---|---|
| Default | Header, search, groups, footer. |
| Searching | Matching rows only; group headers of empty groups hide. |
| No match | The no-match line under the search. |
| Changed binding | The row shows the user's key, as everywhere else. A disabled binding shows "No shortcut" in `caption` `text.tertiary`. |

## Behaviour

- Up and Down move between rows from the search field; Escape clears the search, then closes the popover and returns focus to where it came from (the status item, or the element that had focus when `Mod+/` was pressed).
- Opening it never moves the caret out of the composer for good: closing returns focus to the composer with its draft and caret as they were.
- Accessibility: a dialog named "Keyboard shortcuts"; groups are lists named by their headers; each row is read as "Send, Enter".

## GPUI notes

The popover is the shared Popover anchored to the status item. Rows read the desktop's shortcut table (the one table that also registers the bindings); the list holds no copy of the keys. Key caps are Kbd.

## Desktop and Android differences

Desktop only. Android has no hint row under its composer (its placeholder names `@` and `/`) and no shortcut list in v1.

## Token gaps and open points

Token gaps: none. The 480 px maximum height is a behaviour constant, like the other popovers' row limits.

Open points:
- Escape twice to stop is still a proposal (Composer open points); the row shows it while it stands.
