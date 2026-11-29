# SidebarRow

## Purpose

One row in the Sidebar. It is a project, a workspace, a session or child session, a navigation entry, a team with its hint, a child of a team, a host row under a project, or a section header.

Inventory IDs: D-WS-02 (workspace row and menu), D-HO-01 (host rows under a project). Desktop only. The Bot Teams rows are part of D-WS-29, owned by SidebarTree.

## Anatomy

| Part | Tokens | Size |
|---|---|---|
| Row box, radius `radius.md`, horizontal padding `space.2` | fill from state | height `size.control.default` (28); compact 24; comfortable 32 |
| Leading: project icon, host `server` icon, workspace `git-branch` icon, nav icon; for sessions the AgentStatus glyph then the agent icon (full colour, never a letter or the agent name) | status token, or `text.secondary`; agent icons in their own colours | glyph `size.icon.xs` (12); icons `size.icon.sm` (16) |
| Label | `body` in `text.primary`; `body-strong` when selected | single line |
| Secondary text: owner or org, team hint | `body-sm` or `caption` in `text.secondary` or `text.tertiary` | single line |
| Trailing: count badge, chevron, row action (on hover or focus) | badge fill `badge.neutral.bg` with text `badge.neutral.fg`; chevron `size.icon.xs`; action `size.icon.sm` | badge height `size.badge.height` (16) |
| Review glyph (session rows, SCM-07, A100) | state and checks tint, see Review status | `size.icon.xs` (12) |
| Selected bar | `accent.fg` | `border.width.thick` (2 px) |
| Section header | `overline` in `text.secondary` | height `size.control.compact` (24) |

## Variants and sizes

- Project (top level): the project icon 16 px (A41: folder glyph by default, or the colour and icon the user chose), name `body-strong`, owner or org `body-sm`.
- Workspace: no longer a row (A97, 2026-11-24). Sessions sit directly under their host row; the worktree or folder shows in the session row tooltip and the Session summary.
- Session (under its workspace): AgentStatus glyph 12 px, gap `space.2`, agent icon 16 px (A84), gap `space.2`, title `body`. The agent name is not repeated in the title; it is the icon's tooltip and is in the accessible name (A17).
- Session row tooltip (HIST-02, A101, 2026-11-28): the row stays one line (A97); its metadata is in the row tooltip, after the standard tooltip delay. Lines, each `body-sm`, at most 320 px wide, truncated with an ellipsis: (1) the full title in `text.primary`; (2) "Claude · Opus 5.5", the agent and the model, in `text.secondary`; (3) the branch in `mono-sm`, or the folder path for a folder session, in `text.secondary`; (4) the last activity in words, "Active 12 min ago" or "Running now", in `text.tertiary`. A line whose value the service did not send is left out. The preview is not in the Sidebar tooltip; it lives in the Sessions tab (D-AG-22).
- Session review status (SCM-07, A100, 2026-11-28): when the session's branch has a pull request or merge request, the row ends with one review glyph, 12 px, at the trailing edge. It is the last element of the row; row actions shown on hover or focus sit to its left, so the glyph keeps its column. Nothing is drawn when there is no review, while the first lookup is running, or for a folder session (no branch). A child session that works on its parent's branch does not repeat the glyph. See "Review status" below.
- Child session: same parts, nested under its parent by indentation only, with no connector line (A83). The indent is one step of `size.icon.sm` plus `space.2` (24 px) beyond the parent, so the child's agent icon lines up with the first letter of the parent's title (A85). Deeper children add the same step. Its secondary text names where it runs; a child in another worktree than its parent's has a 12 px `git-branch` icon before its branch (WS-35).
- Navigation entry: icon 16 px, label `body`, optional count badge, chevron when it has children.
- Team: team character 16 px (still at this size), name `body`, status hint at the trailing edge.
- Child (Conference room `messages-square`, Board kanban icon, Files `folder`, Memory `brain`, Routines `calendar-clock`): one indent step (`space.3`, 12 px), icon 16 px, hint trailing.
- Host row (under a project, indented one level, A10): `server` icon, host name, a 6 px connection dot, state word in `caption`. An unreachable host dims only its own row and its workspaces.
- Density changes the row height only.

## States

| State | Tokens | Rule |
|---|---|---|
| Default | label `text.primary`; secondary `text.secondary` | Sits on `surface.frame`. |
| Hover | fill `fill.hover.frame`; row actions shown | `duration.fast`. |
| Pressed | fill `fill.pressed.frame` | While the pointer is down. |
| Focus-visible | `border.focus`, 2 px ring, inset by 2 px | Inset, because the Sidebar edge clips an outer ring. |
| Selected | fill `fill.selected.frame`; bar `accent.fg`; label `body-strong` | Two cues: bar and bold text. |
| Disabled | label and icon `text.disabled`; `aria-disabled` | Not used for workspaces. |
| Loading | `fill.skeleton` bar where the label goes | No spinner in a row. |
| Empty | hint in `text.tertiary`: "Nothing open", "No tasks" | No placeholder card. |
| Error | `triangle-alert` in `status.warning.fg` with "Check"; `octagon-alert` in `status.danger.fg` with "Failed" | The row stays usable. |
| Long content | label truncated with an ellipsis; full name in the tooltip | Never wraps. |
| Disconnected host | row and children `text.tertiary`; glyph `agent.unreachable`; "Last known state, 5 min ago" | Dimmed, with the age. |

## Review status (SCM-07, A100)

A97 removed the worktree row, and the worktree belongs to the session, so the review glyph moved from the worktree row to the session row that owns the branch. The detail and the browser link are in the Session summary Environment card (SessionSummaryCard.md).

**Glyph.** The shape tells the review state. The tint tells the checks, but only while the review is open; a draft, merged or closed review keeps its state tint whatever its checks say (pv96 rule).

| Review state | Lucide icon | Tint |
|---|---|---|
| Open, checks failing | `git-pull-request` | `status.danger.fg` |
| Open, checks running | `git-pull-request` | `status.warning.fg` |
| Open, checks passing or no checks | `git-pull-request` | `status.success.fg` |
| Draft | `git-pull-request-draft` | `text.tertiary` |
| Merged | `git-merge` | `review.merged.fg` (new token, design-system 2.12.2) |
| Closed | `git-pull-request-closed` | `text.tertiary` |
| Several open reviews on the branch | `git-pull-request` | the worst of their checks: failing, then running, then passing |

- The same icons are used for every provider. An open GitLab merge request uses `git-pull-request`, not `git-merge`, so merged keeps one meaning.
- The glyph is not a separate click target: a click on it selects the row, as anywhere on the row. The row menu gets "Open review page in browser" when the provider gives a URL.
- Tooltip and accessible name. The noun follows the provider: "Merge request" for GitLab, "Pull request" for the others. Examples: "Pull request #128: open, checks failing", "Merge request !42: draft", "Pull request #128: merged", "2 pull requests: 1 with failing checks". The row's accessible name adds the same words after the session state.
- Last known state: when a lookup fails or the provider rate-limits, the glyph keeps the last known state. On an unreachable host it is dimmed with the row (`text.tertiary`), and the tooltip adds "Last known state, 5 min ago".
- Every tint gives at least 4.3:1 on `surface.frame` and on `fill.selected.frame` in both themes (3:1 is required for an icon).

## Behaviour

- Keyboard: a row is an item of SidebarTree (roving focus). Enter opens. Right and Left expand and collapse groups. Shift+F10 or the menu key opens the row menu (D-WS-02).
- Focus ring: inset 2 px, `border.focus`.
- Pointer: click selects and opens. Right-click opens the row menu. Hover shows the row actions.
- Motion: fills change with `duration.fast`; expand and collapse use `duration.moderate`. Reduced motion: instant.
- Accessibility: role `treeitem` inside the tree, `button` for navigation entries. Name includes count and state: "Prototypes, 2, collapsed". Host rows expose "Connected" or "Last known state, 5 min ago". Session rows name the agent and state first: "Codex, Running, Feed endpoints"; child rows expose their level.
- Extensions: rows only inside an extension's own sidebar section (D-SL-05). Labels up to 80 characters with an ellipsis, up to 3 trailing actions. An extension cannot restyle core rows.

## GPUI notes

A row is a flex row in a fixed-height box. Truncate text with the layout's ellipsis. Use the AgentStatus component for glyphs. Draw the selected bar as a 2 px rectangle at the row's left inner edge. Precompute fills.

## React Native notes

Not on Android. Use the list row (ListRow, M-WS-01): 48 dp touch target, a TalkBack label with the state, and long-press actions as `accessibilityActions`.

## Desktop and Android differences

Desktop: 28 px rows, hover actions, keyboard tree navigation. Android: list rows with long-press action sheets (M-WS-02).

## Copy

- Entries: "Prototypes", "Tasks", "Automations", "MassOrca Mobile".
- Team children: "Conference room", "Board", "Files", "Memory", "Routines".
- Hints: "Nothing open", "No tasks". Host: "Last known state, 5 min ago".
- Error: "Check", "Failed".
- Review: "Pull request #128: open, checks failing", "Merge request !42: draft", "Open review page in browser".

## Token gaps and open points

Token gaps: `review.merged.fg` for the merged review glyph (design-system 2.12.2; not in `tokens.json` yet, the building session adds it). The count badge is the neutral badge (`badge.neutral.bg`, `badge.neutral.fg`, `size.badge.height`).

Open points:
- Selected rows use the bar and bold text. Confirm both are wanted, or keep one.
- The bar colour is `accent.fg`, to match the rail. The foundations do not name a colour for selected rows. Confirm.
