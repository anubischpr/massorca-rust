# SidebarTree

## Purpose

The Sidebar: the tree of projects, groups, workspaces and hosts in Workspaces mode, and the list of teams in Bot Teams mode. It sits on the Frame beside the Activity rail, below the Title bar, and the sidebar toggle hides it.

Inventory IDs: D-WS-01 (Workspaces tree), D-WS-29 (Bot Teams sidebar), D-HO-01 (hosts under each project). Desktop only.

## Anatomy

Workspaces mode, top to bottom:

| Part | Tokens | Size |
|---|---|---|
| "+ Create" primary button (opens the start page) | fill `accent.default`, label `text.on-accent`, `label` type, `radius.md` | height `size.control.default` (28) |
| Search field | fill `surface.sunken`, border `border.strong`, placeholder `text.tertiary` | height 28; icon `size.icon.sm` (16) |
| Entries (SidebarRow, nav), each with its icon on the left (A21): Prototypes (`shapes`) with count "2" and chevron, Tasks (`list-checks`), Automations (`workflow`), MassOrca Mobile (`smartphone`) | `body` text, `text.secondary` icons | row 28 |
| "Projects" header with actions: bell (notifications), list-filter (filter), folder-plus (add folder), plus (new project) | `overline` text in `text.secondary` | header 24 (`size.control.compact`); actions 16 px icons in 24 px boxes |
| Group rows (A113): chevron, `folders` icon in the group's colour, name, project count; projects inside are indented one step | SidebarRow group | row 28 |
| Project rows (top level or inside a group, A10): the project icon (A41: the folder glyph or the user's chosen icon, 16 px), name, owner or org in secondary text | SidebarRow project | row 28 |
| Host rows under each project, one per host where the project lives (D-HO-01): `server` icon, host name, connection dot, state word | SidebarRow host | row 28 |
| Sessions directly under their host row (A97; no workspace row): AgentStatus glyph 12 px, the agent icon 16 px (A84), session title | SidebarRow session | row 28 |
| Child sessions nested under their parent session, by indentation only, no connector lines (A83); the indent places the child's agent icon in line with the first letter of the parent's title (A85) | SidebarRow session, child | row 28 |
| Group "Unknown" for projects with no repository | SidebarRow group | row 28 |
| Group "No project" (A95, A97) after the projects, struck-through folder icon: sessions started with "No project", under their host rows like a project; hidden when empty | SidebarRow project | row 28 |

### Session rows (A97, 2026-11-24)

- **What a row is.** One session. There is no workspace row: the workspace (git worktree and branch, or plain folder) belongs to the session and is not a level of the tree.
- **Label.** The session title. Until the agent sets one, the row shows the branch name of its worktree (a plain folder shows the folder name).
- **Where the worktree shows.** In the row tooltip ("feat/billing-export · ~/oppm-worktrees/feat-billing-export", or the folder path), in the Session summary Environment card (Repository and Branch rows), and in the row menu (Copy path, Open folder, Reveal in Work panel). Never as a row of its own.
- **A session whose agent stopped** stays as a row with the idle glyph (artboard: fix-run-period). Rows leave the tree only when the session is archived or deleted.
- **A workspace created without a session yet** (New workspace form, or the start page before the first message) shows one session row with the idle glyph, the chosen agent's icon and the branch name as its title; the first message turns it into the running session.
- **A folder workspace** (no git) works the same; its tooltip shows the folder path and no branch.
- **A workspace with no session left** (all archived or deleted) has no row; it is reached from the project row menu (New session in an existing worktree) and from Workspace cleanup.
- **No project.** Sessions started with "No project" sit in a "No project" group after the projects, under their host rows; they run in the folder set in Settings, General (A95).
- **Order.** Groups and projects with no group in the order the user arranged them (A113; new projects last, outside any group), projects inside a group in their own order; host rows This PC first, then the others by name; sessions under a host oldest first, so rows do not jump while agents work; child sessions under their parent in launch order (artboard: Feed endpoints, then Integration tests).
- **Nesting and indent.** Project 8 px, host 24 px, session 40 px, child 62 px, so the child's agent icon lines up with the first letter of the parent title (A85); no connector lines (A83). An unreachable host dims its row and its sessions (A10).
- **Android.** The Projects list keeps A82: a host label only when the project lives on more than one host.
| Footer: help, locate, panel toggle | icons `text.secondary` | 28 |

Bot Teams mode (D-WS-29): search field; "All teams" row; one team row with its team character, then child rows "Conference room" (`messages-square`, hint "Nothing open") and "Board" (the kanban icon, A25; hint "No tasks"); "Projects" header with filter and plus; rows "Files" (`folder`), "Memory" (Lucide `brain`, A24), "Routines" (`calendar-clock`); the same footer.

The grouping is by project, never by host (A10): a project that lives on two hosts shows two host rows under it, and an unreachable host dims only its own row and the sessions under it.

### Project groups and moving (A113, 2026-11-30)

- **What a group is.** A named folder for projects, one level deep, at the top of the Projects tree. It holds projects only: never hosts, workspaces or sessions, and never another group. It is not per host: the tree is grouped by project (A10), so a project that lives on two hosts sits in one group and shows its two host rows inside it. Groups and their order belong to the user's arrangement of projects, the same one the project order already uses; the core decides where it is stored, and every window and the Android Projects list show the same groups.
- **Row (SidebarRow, group variant).** 28 px at indent 8: chevron 12 `text.tertiary`; `folders` 16 in the group's colour (`group.color.<name>`), or `text.secondary` with no colour; name in `body-strong`; the number of projects in `caption` `text.tertiary` at the trailing edge. Inside a group: project 24, host 40, session 56, child 78. Projects with no group keep 8, 24, 40, 62.
- **Order.** Groups and projects with no group share one top-level order that the user arranges; a new group is placed above the project it was made from, a new project goes last and outside any group. Projects inside a group keep their own arranged order. "Unknown" and "No project" stay last and cannot be grouped, renamed, coloured or moved.
- **Create.** From a project row's Menu: Move to group, then "New group…". The group is created above that project, holding it, with its name field open ("New group" selected). The command palette has "New project group", which creates an empty group at the top. There is no extra button on the Projects header.
- **Rename.** F2 on the group row, or Rename in its Menu: an inline TextField (24 px, `surface.sunken`, focus ring) in place of the name. Enter saves, Escape cancels, and an empty name keeps the old one. Names need not be unique.
- **Colour.** Colour in the group's Menu opens a submenu: "No colour", a divider, then Blue, Teal, Green, Amber, Rose and Violet, each with a 12 px swatch dot; the current one is checked. Colour tints the group icon only, never the row, its text or its projects, and never carries a state: state stays in the AgentStatus glyphs.
- **Collapse.** The chevron, a click on the row, Left and Right, as for a project. Collapse is remembered with the group. A collapsed group shows, before its count, the worst state among its sessions: Error first, then Waiting for you, as "Show N more" does; Idle, Done and Unreachable show nothing. Opening a session inside a collapsed group from elsewhere (command palette, notification, Locate) expands the group.
- **Reorder.** Drag a group row or a project row; a 2 px `accent.fg` insertion line shows where it lands, and the dragged row follows the pointer as a `surface.overlay` ghost with `shadow.e2`. From the keyboard: "Move up" and "Move down" in the row's Menu. A group moves with all its projects.
- **Move.** Only a project moves, and only between groups and the top level: drag it onto a group row (the row fills `accent.subtle.frame` with a 1 px `accent.fg` ring) or into a group's list, or use its Menu, Move to group, which lists "No group" (checked for a project with no group), a divider, the groups in order with their icons (the current one checked), a divider and "New group…". A workspace or a session never moves to another project, and there is no "Move workspace": a workspace is a git worktree (or folder) of its own project's repository on its host, so it cannot belong to another project. To work on another project, start a new session there. Moving a project does not touch its hosts, workspaces or sessions.
- **Delete.** "Delete group" (danger text) in the group's Menu. An empty group is deleted at once, with a Toast "Group "Archive later" deleted" and Undo. A group with projects asks first through Dialog (X-DLG-01, default variant, since nothing is lost): title "Delete group "Client work"?", body "Its **2 projects** move back to the top level. No project, workspace or session is deleted.", buttons Cancel and "Delete group". Its projects return to the top level at the group's place, in their order. Deleting a group never deletes a project.
- **Empty group.** Under the group row, EmptyState inline size (A112): "No projects in this group" and "Drag a project here, or use Move to group."
- **Search and filter.** A project that matches shows inside its group, and the group expands while the search is active; a group whose name matches shows all its projects. Groups with no match are hidden. Clearing the search restores the remembered collapse.
- **Keyboard and accessibility.** The group row is a tree item at level 1 with expanded state; its projects are level 2. Accessible name "Group Client work, 2 projects". Delete on a group row opens the delete flow above.
- **Android.** The Projects list shows each group as a collapsible header (icon in its colour, name, count) over its projects, in the same order. Create, rename, colour, reorder and move are desktop only in the first version; Android reads them.

## Variants and sizes

- Two contents, one chrome: the Workspaces tree and the Bot Teams list. Both sit on `surface.frame` with no border.
- Width: `layout.sidebar.default` (256), min `layout.sidebar.min` (200), max `layout.sidebar.max` (400). Remembered per window.
- Row height follows density: `size.control.compact` (24), `size.control.default` (28), `size.control.comfortable` (32).
- Hidden: width 0. The rail and the Canvas corner stay visible.

## States

| State | Tokens | Rule |
|---|---|---|
| Default | `surface.frame` | No border or shadow to the rail or Title bar. |
| Focus within | row focus ring | One tab stop for the tree. |
| Loading | rows as `fill.skeleton` bars, 3 to 5 | On first load and after a mode switch. No spinner. |
| Empty, Workspaces | `text.tertiary` "No projects yet" | The "+ Create" button stays. |
| Empty, Bot Teams | `text.tertiary` "No teams yet" | Proposed copy. |
| Filtered, no match | `text.tertiary` "No match for \"name\"" | Clears with the search field. |
| Error | `status.warning.fg` `triangle-alert` with "Check", and a text button "Retry" | Other rows still work. |
| Long content | names truncate with an ellipsis; full name in tooltip | Never wraps. |
| Disconnected host | host row and its workspaces dimmed in `text.tertiary`; glyph `agent.unreachable`; "Last known state, 5 min ago" | Dimmed, with the age. Never "stopped". |

## Behaviour

- Keyboard: the tree has one tab stop. Up and Down move between rows. Right expands a group or moves to its first child; Left collapses or moves to the parent. Enter opens. Home and End jump to the ends. Typing moves to the next row whose name starts with that text. Tab leaves the Sidebar. F6 cycles regions.
- Focus order: after the Activity rail, before the Conversation.
- Pointer: click selects and opens. Right-click or Shift+F10 opens the row menu (D-WS-02). The right edge is a splitter (`border.splitter.hit`, 6 px); drag resizes, double-click resets to 256.
- Responsive: dragging below 200 collapses the Sidebar at 160 (min minus 40); dragging back out reopens it at 200.
- Motion: width changes use `duration.moderate` with `ease.standard`. Content keeps its final width and is clipped. Reduced motion: instant.
- Accessibility: landmark `navigation`, name "Sidebar". Rows expose level, expanded and selected state. Count badges are part of the name ("Prototypes, 2").
- Extensions: a sidebar section (D-SL-05) below the core tree, collapsed by default. Header up to 24 characters, up to 2 header icon buttons, rows up to 80 characters, up to 3 trailing actions per row. An extension cannot restyle core rows, add rows outside its section, expand itself, or appear in the other mode unless it declares it.

## GPUI notes

Render the tree as a virtualised list inside a ScrollArea. Row fills are precomputed solid colours. Draw row menus in the overlay layer, not inside the Sidebar clip. The "+ Create" button is a flat accent fill with no shadow.

## React Native notes

Not on Android. Workspaces are the list M-WS-01 (a master pane on wide layouts), and teams have their own screens. Do not port this tree.

## Desktop and Android differences

Desktop: one tree with keyboard navigation, hover actions and a splitter. Android: separate list screens; no tree, no splitter. The Android Projects list follows the same structure (A82, A88): project headers, a small host label per host, agent icons on session rows and nested child sessions.

## Copy

- Workspaces: "Create" (shown as "+ Create"), "Search", "Prototypes", "Tasks", "Automations", "MassOrca Mobile", "Projects", "Unknown".
- Bot Teams: "Search", "All teams", "Conference room", "Board", "Projects", "Files", "Memory", "Routines".
- Hints: "Nothing open", "No tasks".
- Project groups (A113): "New group…", "New project group", "Move to group", "No group", "Move up", "Move down", "Rename", "Colour", "No colour", "Blue", "Teal", "Green", "Amber", "Rose", "Violet", "Delete group", "Delete group "{name}"?", "Its {n} projects move back to the top level. No project, workspace or session is deleted.", "Group "{name}" deleted", "Undo", "No projects in this group", "Drag a project here, or use Move to group."
- Empty: "No projects yet", "No teams yet".
- Host state: "Last known state, 5 min ago".
- Accessible names: "Workspaces", "Teams".

## Token gaps and open points

Token gaps: none. Count badges use the neutral badge (`badge.neutral.bg`, `badge.neutral.fg`).

Open points:
- The reference shows "+ Create" in a neutral light fill. This spec uses `accent.default` because the owner called it the primary button, and the foundations give one primary accent action per view. Confirm.
- Prototypes is a core entry (pending-owner-review item 1); its Sidebar row comes from D-SL-05.
- The footer icons (help, locate, panel toggle) have no action in the inventory. Confirm their actions.
