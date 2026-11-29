# UsageRing

## Purpose

A 32 px circular meter that shows one agent provider's usage, with the provider's mark inside it. On desktop it sits in the Activity rail and opens a usage popover. On Android it sits on the host card as a read-only meter.

Inventory IDs: D-SH-15 (rail, Desktop), D-AC-06 (full usage page, Desktop), M-HM-02 (host card, Android). Platform: both. Rulings: A102, A103, A104 (2026-11-29).

## Anatomy

| Part | Tokens | Size |
|---|---|---|
| Track, full circle | `usage.ring.track` | ring 32 px (`size.usage.ring`), stroke `border.width.thick` (2 px) |
| Arc, from 12 o'clock, clockwise, round ends | `usage.ring.1` to `usage.ring.6` by provider slot; `usage.ring.warn` from 80 percent; `usage.ring.limit` from 95 percent | same stroke |
| Provider mark, centred | the shared AgentIcon asset in its own colours, never the slot colour and never tinted (A102); a single-ink mark (for example Codex) draws in `text.primary` | `size.icon.sm` (16 px) (A102: 16 px is right; artboards that drew 14 px were wrong) |
| Warning dot, top-right of the mark | `usage.ring.warn` | `size.indicator.dot` (6 px) |
| Limit dot, top-right of the mark | `usage.ring.limit` | `size.indicator.dot` (6 px) |
| Usage popover, desktop only | see "Usage popover" below | `layout.popover.width.sm` (280 px) |

## Variants and sizes

- Single arc: one window reported (for example weekly).
- Double arc: two windows reported (inner arc 5-hour, outer arc weekly). This comes from the pv96 build and is an open point. The popover always shows every reported window, whichever the ring shows.
- One size: `size.usage.ring` (32 px) in the rail and on the host card.

## States

The mark never changes colour. State is carried by the track, the arc, the dot and the name, so AgentIcon needs no tint option (A102).

| State | Tokens | Rule |
|---|---|---|
| Default | arc on `usage.ring.track` | Arc length equals the usage percentage. |
| Hover (desktop) | fill `fill.hover.frame` behind the rail button; ring unchanged | Popover opens after `duration.tooltip-delay`. |
| Pressed | fill `fill.pressed.frame` | While the pointer is down. |
| Focus-visible | `border.focus` ring, 2 px, offset 2 px, around the 36 px rail button | Keyboard only. |
| Selected (popover pinned) | fill `fill.selected.frame` | Stays while the popover is pinned open. |
| Disabled or unavailable | track only, no arc; mark unchanged | Name: "Usage unavailable". |
| Loading | 90 degree arc in `text.tertiary`, turning at `duration.spinner` with `ease.linear` | No value yet. |
| Empty | track only | Name: "Usage not reported". |
| Signed out | track only; mark unchanged | Name: "Claude signed out". |
| Error | track and the last arc, plus a `size.indicator.dot` (6 px) dot in `status.danger.solid`; mark unchanged. Once the last value is older than the ACC-15 cache limit (30 min, 24 h for rate-limited data), track only plus the dot (A103) | Name keeps the last value while it is kept: "Usage could not be read, last value 62 percent"; after it is dropped: "Usage could not be read". |
| Long content | N/A | Percentages above 100 clamp to a full arc in the limit colour. |
| Disconnected host | arc in `text.tertiary`; mark unchanged | Name adds the age: "last known 5 min ago". Android host card. |

## Usage popover (desktop, A102)

The popover shows each usage window as a bar, so the reading is visual and matches the bars on the full usage page (D-AC-06). Rings are not repeated inside it: the ring in the rail is the summary, the bars are the detail.

Container: `surface.overlay`, `border.default`, `shadow.e2`, `radius.lg`, width `layout.popover.width.sm` (280 px), padding `space.3`. It opens beside the rail button (to its right, top edges aligned, `space.2` gap), shifting up to stay inside the window.

From top to bottom:

1. **Header**, one row, height 20 px: the AgentIcon (16 px, own colours), `space.2`, the title "Claude usage" in `body-strong` `text.primary`. At the trailing edge the plan name ("Max") in `caption` `text.secondary`. When the provider does not report a plan, the plan name is left out; there is no "Plan not reported" text.
2. **Window blocks**, `space.3` below the header and `space.3` apart, one per reported window, in this order: 5-hour, weekly, per-model weekly ("Weekly, Fable"), monthly, then named buckets in the provider's order (label = the bucket name, for example "Gemini 2.5 Pro"). At most 4 bars; the rest is counted in a line "2 more on the usage page" (`caption` `text.tertiary`, `space.2` below the last block). Each block is three lines:
   - Line 1, height 20 px: the window label ("5-hour window", "Weekly window") in `body-sm` `text.secondary` at the start; the percentage ("62%") in `body-strong` tabular `text.primary` at the trailing edge.
   - Line 2, `space.1` below: the bar, full width, height `size.progress.height` (4 px), `radius.full`. Track `progress.track` with `border.subtle` 1 px, as in Progress; fill the provider's slot colour `usage.ring.N`, `usage.ring.warn` from 80 percent, `usage.ring.limit` from 95 percent. Fill width equals the percentage, clamped at 100.
   - Line 3, `space.1` below: "Resets in 2 h 10 min" (or "Resets Monday 09:00" when more than a day away) in `caption` `text.tertiary`.
3. **Extras**, only when reported, after a `border.subtle` 1 px line with `space.2` above: "Extra usage" in `body-sm` `text.secondary` with the amount at the trailing edge ("$12.40 of $50", or "1,200 credits", `caption` tabular `text.primary`), plus a 4 px bar in `text.secondary` when a spend limit is known; Codex reset credits as a line "2 reset credits available". Extras never take the slot or warning colours.
4. **Footer**, `space.3` below the last block, with a `border.subtle` 1 px line above it and `space.2` padding above the text: "Checked 1 min ago" in `caption` `text.tertiary` at the start, then `space.1` and a compact IconButton (24 px, rotate-cw 16 px) with the tooltip and name "Refresh usage" (A104); the link "Open usage page" in `body-sm` `accent.fg` at the trailing edge, which opens D-AC-06.

Popover states:

| State | What shows |
|---|---|
| Loading | Header, then one Skeleton block per expected window with the same three lines as a real block (label line, bar, reset line), so the height does not change when values arrive (A103); no percentages. Footer without "Checked". |
| Unavailable | Header, then "Usage unavailable" in `body-sm` `text.secondary` and the reason when the provider gives one. No bars. Footer without "Checked". |
| Not reported (empty) | Signed in, but no window came back. The ring is track only and the popover says "Usage not reported. Claude did not return any usage window for this account." in `body-sm` `text.secondary`. This is a successful read, so the footer shows "Checked 1 min ago" (A103). |
| Signed out | The account has no usable sign-in (pv96 failure kinds missing credentials, stale token). Ring: track only. Popover: "Signed out. Sign in to Claude on This PC to see usage." and the footer link becomes "Open accounts" (D-AC-01). Ring name: "Claude signed out". |
| Warning | A window at 80 percent or more: its bar and the ring arc in `usage.ring.warn`, plus the warning dot on the ring. |
| Error | While the last good values are no older than the ACC-15 cache limit (30 min, 24 h for rate-limited data): those values with their bars, then a row with octagon-alert 12 px, `space.1` gap, and "Could not read usage. Showing the last value." in `body-sm` `status.danger.fg`; footer "Checked 12 min ago" shows the age of the last good read. Past the limit the values are dropped: no bars, the row reads "Could not read usage.", and the footer has no "Checked" (A103). The core keeps the last good windows and their read time for this. |
| Disconnected host | The last values; bar fills in `text.tertiary`; footer "Last known state, 5 min ago". |
| Over the limit | Bar full in `usage.ring.limit`; the percentage shows the real number ("104%"). |

Refresh (A104). The footer's "Refresh usage" button calls `usage.refresh` for this provider and its active account. It is the only refresh control besides the usage page (D-AC-06); the row menu gets none. The core applies the ACC-15 debounce, so the button never disables itself to enforce it.

| Popover state | Refresh button |
|---|---|
| Default, Warning, Over the limit, Empty, Unavailable, Error | Shown and enabled. |
| Refreshing (a refresh is running and values are already shown) | Values stay; the button shows its loading state (spinner replaces the icon after 200 ms) and is disabled; "Checked" reads "Checking…". |
| Loading (no value yet) | Shown in its loading state, disabled. |
| Signed out | Hidden; the footer link is "Open accounts". |
| Disconnected host | Shown and disabled; tooltip "Host disconnected". |

Tab order in the popover: Refresh usage, then the footer link. Enter or Space on the ring still moves focus to the link.

What each agent reports (pv96 usage readers, `src/shared/rate-limit-types.ts`), so the popover draws only these:

| Agent | Windows and extras |
|---|---|
| Claude | 5-hour, weekly, per-model weekly (Fable), extra usage in currency |
| Codex | 5-hour, weekly, plan, reset credits |
| Gemini | named per-model buckets |
| Antigravity | 5-hour, weekly, named buckets |
| Cursor | monthly, named plan pools, plan |
| OpenCode Go | 5-hour, weekly, monthly, extra usage |
| Grok | 5-hour, weekly, monthly |
| ZCode | 5-hour, weekly, monthly, plan |

## Behaviour

Opening and closing (A102):

- Hover is the rule: pointer over the ring opens the popover after `duration.tooltip-delay`, without moving focus. Moving onto the popover keeps it open. Leaving both the ring and the popover closes it after `duration.base`. While it is open from hover, the ring shows the hover fill, not the selected fill.
- Click also opens it, pinned: it stays open when the pointer leaves, and the ring shows `fill.selected.frame`. A second click on the ring, a click outside or Esc closes it.
- Keyboard: Enter or Space on the focused ring opens it pinned and moves focus to the "Open usage page" link. Esc closes it and returns focus to the ring. Tab out of the popover closes it.
- Only one usage popover is open at a time; hovering another ring replaces it.

Other:

- Motion: the popover fades and moves 4 px over `duration.fast` with `ease.enter`. A changed value sweeps the arc and the bar over `duration.base` with `ease.standard`. Loading turns at `duration.spinner` with `ease.linear`. Reduced motion: the popover appears instantly and values change instantly; the loading spinner keeps turning (4.7).
- Accessibility: the ring has role `progressbar`, value 0 to 100, with the name carrying the numbers: "Claude usage 62 percent, resets in 2 days". The popover is a dialog named "Claude usage"; each bar is a `progressbar` named "5-hour window 62 percent, resets in 2 hours 10 minutes". Announce only when a threshold (80 or 95 percent) is crossed, as a polite status.
- Responsive: fixed size.
- Extensions: an extension may ask for a usage slot through the model picker (contribution point 12). It cannot choose a colour; the core assigns slots 1 to 6 in order of first use.

## GPUI notes

Draw the track as a stroked circle and the arc as a stroked path from 12 o'clock with round caps. Precompute the arc path per whole percentage, or draw it in a canvas element. Do not use a conic gradient or blur. The provider mark is the shared AgentIcon at 16 px in its own colours. The dots are 6 px solid circles drawn in the overlay layer at the mark's top-right corner.

Popover bars are two rounded rectangles (track, then fill with the same radius, clipped to the track). Use the shared hover-popover helper: open on hover after the delay, keep open while the pointer is over the trigger or the popover, close after `duration.base`; a click sets the pinned flag.

## React Native notes

On the Android host card, draw the ring with `react-native-svg` (`Circle` with `strokeDasharray` and `strokeLinecap="round"`), 32 dp with a 2 dp stroke. The ring is display-only: it is not focusable, and the host card is the 48 dp target. Give the card `accessibilityRole` "progressbar" or a text value with the same name as desktop. Do not use gradients.

## Desktop and Android differences

Desktop: an interactive rail item with a popover, and the full view at D-AC-06. Android: a read-only meter on the host card, with detail at M-AC-01, which uses the same window bars.

## Copy

- Name: "Claude usage 62 percent, resets in 2 days".
- Popover title: "Claude usage" (the provider's name). Window labels: "5-hour window", "Weekly window". Reset lines: "Resets in 2 h 10 min", "Resets Monday 09:00". Footer: "Checked 1 min ago", "Open usage page".
- The plan name shows only when the provider reports it.
- Unavailable: "Usage unavailable". Empty: "Usage not reported". Error: "Usage could not be read. Last value 62 percent"; in the popover "Could not read usage. Showing the last value."
- Threshold announcements: "Usage at 80 percent", "Usage at 95 percent".

## Token gaps and open points

Token gaps: none. Where the artboard CSS differs from a token, the token wins (A103): captions are `caption` (11 px on desktop), the popover radius is `radius.lg` (8 px), the error icon-to-text gap is `space.1` (4 px). The ring is `size.usage.ring` on both platforms, the dots are `size.indicator.dot`, the popover is `layout.popover.width.sm`, and the bars use `size.progress.height` and `progress.track`.

Open points:
- Double arc (5-hour inside, weekly outside) comes from the pv96 build only. The owner decides whether v1 shows one arc or two.
- Provider marks in full colour (pending-owner-review item 32). A102 applies full colour now, matching Avatar; if the owner chooses single-ink marks, only the mark asset changes.
- The thresholds (80 and 95 percent) follow design-system section 2.12. Confirm they match the provider limits shown on D-AC-06.
