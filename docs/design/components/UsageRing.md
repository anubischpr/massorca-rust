# UsageRing

## Purpose

A 32 px circular meter that shows one agent provider's usage, with the provider's mark inside it. On desktop it sits in the Activity rail and opens a usage popover. On Android it sits on the host card as a read-only meter.

Inventory IDs: D-SH-15 (rail, Desktop), D-AC-06 (full usage page, Desktop), M-HM-02 (host card, Android). Platform: both. Rulings: A102, A103, A104, A106 (2026-11-29), A114, A116, A118, A119, A120 (2026-11-30), A122, A123 (2026-12-01).

## Anatomy

| Part | Tokens | Size |
|---|---|---|
| Track, full circle | `usage.ring.track` | ring 32 px (`size.usage.ring`), stroke `border.width.thick` (2 px) |
| Arc, from 12 o'clock, clockwise, round ends | the agent's own colour (A119: declared brand colour, else derived from the icon, else `usage.ring.1` to `usage.ring.6` by first use), also at warning; `usage.ring.limit` when 5 percent or less is left (95 percent used) | same stroke; length is the percentage left (A106) |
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
| Default | arc on `usage.ring.track` | Arc length equals the percentage left: 100 minus the percentage used, rounded down, never below 0. A full ring is an unused window; the arc shrinks as the window is used (A106). |
| Hover (desktop) | fill `fill.hover.frame` behind the rail button; ring unchanged | Popover opens after `duration.tooltip-delay`. |
| Pressed | fill `fill.pressed.frame` | While the pointer is down. |
| Focus-visible | `border.focus` ring, 2 px, offset 2 px, around the 36 px rail button | Keyboard only. |
| Selected (popover pinned) | fill `fill.selected.frame` | Stays while the popover is pinned open. |
| Disabled or unavailable | track only, no arc; mark unchanged | Name: "Usage unavailable". |
| Loading | 90 degree arc in `text.tertiary`, turning at `duration.spinner` with `ease.linear` | No value yet. |
| Empty | track only | Name: "Usage not reported". |
| Tokens only | track only, no arc, no dot | Windows came back with token counts but no percentage (A106). Name: "Claude usage: 297k tokens this week, limit not reported". |
| Signed out | track only; mark unchanged | Name: "Claude signed out". |
| Error | track and the last arc, plus a `size.indicator.dot` (6 px) dot in `status.danger.solid`; mark unchanged. Once the last value is older than the ACC-15 cache limit (30 min, 24 h for rate-limited data), track only plus the dot (A103) | Name keeps the last value while it is kept: "Usage could not be read, last value 38 percent left"; after it is dropped: "Usage could not be read". |
| Refreshing sign-in | track and the last arc in the colour it was read with (the agent's colour or `usage.ring.limit`, with the warning or limit dot when the last value had one); no danger dot; mark unchanged. Once the last value is older than the ACC-15 cache limit, track only, no dot (A114) | The stored access token expired and the agent's CLI is refreshing its sign-in. Name: "Claude usage 38 percent left, refreshing sign-in"; after the value is dropped: "Claude refreshing sign-in". |
| Long content | N/A | Used at or above 100 percent, or a window the vendor marks `limited`, is 0 percent left: no arc, and the limit dot shows (A106). |
| Disconnected host | arc in `text.tertiary`; mark unchanged | Name adds the age: "last known 5 min ago". Android host card. |

## Usage popover (desktop, A102)

The popover shows each usage window as a bar, so the reading is visual and matches the bars on the full usage page (D-AC-06). Rings are not repeated inside it: the ring in the rail is the summary, the bars are the detail.

Container: `surface.overlay`, `border.default`, `shadow.e2`, `radius.lg`, width `layout.popover.width.sm` (280 px), padding `space.3`. It opens beside the rail button (to its right, top edges aligned, `space.2` gap), shifting up to stay inside the window.

From top to bottom:

1. **Header**, one row, height 20 px: the AgentIcon (16 px, own colours), `space.2`, the title "Claude usage" in `body-strong` `text.primary`. At the trailing edge the plan name ("Max") in `caption` `text.secondary`. When the provider does not report a plan, the plan name is left out; there is no "Plan not reported" text.
2. **Window blocks**, `space.3` below the header and `space.3` apart, one per reported window, in this order: 5-hour, weekly, per-model weekly ("Weekly, Fable"), monthly, then named buckets in the provider's order (label = the bucket name, for example "Gemini 2.5 Pro"). At most 4 bars; the rest is counted in a line "2 more on the usage page" (`caption` `text.tertiary`, `space.2` below the last block). Each block is three lines:
   - Line 1, height 20 px: the window label ("5-hour window", "Weekly window") in `body-sm` `text.secondary` at the start; what is left ("38% left") in `body-strong` tabular `text.primary` at the trailing edge (A106). The number is 100 minus the percentage used, rounded down, so it never shows more than is left. At 0 left the trailing text reads "Limit reached" in `body-strong` `status.danger.fg`.
   - Line 2, `space.1` below: the bar, full width, height `size.progress.height` (4 px), `radius.full`. Track `progress.track` with `border.subtle` 1 px, as in Progress; fill the agent's colour (A119), also at warning, `usage.ring.limit` when 5 percent or less is left. At warning the trailing text turns `status.warning.fg` after a triangle-alert glyph; at limit it turns `status.danger.fg` after an octagon-alert glyph (A119). Fill width equals the percentage left, so the bar drains as the window is used, like the ring's arc (A106). At 0 left there is no fill and the track's 1 px border takes `usage.ring.limit`, so the empty bar still reads as the limit.
   - Line 3, `space.1` below: "Resets in 2 h 10 min" (or "Resets Monday 09:00" when more than a day away) in `caption` `text.tertiary`.
   - Tokens-only block (A106): a window with `tokens` but no `used_percent` keeps its place in the order. Line 1 has the label and the count ("297k tokens", the desktop model's existing token text) in `body-strong` tabular `text.primary`. There is no bar, because there is no limit to measure against; line 3 shows the reset when it is known and is left out when it is not. When every shown block is tokens-only, one note follows the last block, `space.2` below it: "Limits were not reported, so only token counts show." in `caption` `text.tertiary`. A window with both a percentage and tokens shows the percentage only; the usage page (D-AC-06) has the tokens.
3. **Extras**, only when reported, after a `border.subtle` 1 px line with `space.2` above: "Extra usage" in `body-sm` `text.secondary` with the amount at the trailing edge ("$12.40 of $50", or "1,200 credits", `caption` tabular `text.primary`), plus a 4 px bar in `text.secondary` when a spend limit is known; Codex reset credits as a line "2 reset credits available". Extras never take the slot or warning colours.
4. **Footer**, `space.3` below the last block, with a `border.subtle` 1 px line above it and `space.2` padding above the text: "Checked 1 min ago" in `caption` `text.tertiary` at the start, then `space.1` and a compact IconButton (24 px, rotate-cw 16 px) with the tooltip and name "Refresh usage" (A104); the link "Open usage page" in `body-sm` `accent.fg` at the trailing edge, which opens D-AC-06, the Settings section Usage, scrolled to this account's card (A122).

Popover states:

| State | What shows |
|---|---|
| Loading | Header, then one Skeleton block per expected window with the same three lines as a real block (label line, bar, reset line), so the height does not change when values arrive (A103); no percentages. Footer without "Checked". |
| Unavailable | Header, then "Usage unavailable" in `body-sm` `text.secondary` and the reason when the provider gives one. No bars. Footer without "Checked". |
| Tokens only (A106) | Signed in, and windows came back with token counts but no percentage (the owner's Claude account: "5-hour: 0 tokens", "Weekly: 297k tokens"). The ring is track only, with no dot. The popover shows a tokens-only block per window ("5-hour window" "0 tokens", "Weekly window" "297k tokens") and the note "Limits were not reported, so only token counts show.". A successful read, so the footer shows "Checked 1 min ago". |
| Not reported (empty) | Signed in, but no window came back, or none carries a percentage or a token count. The ring is track only and the popover says "Usage not reported. Claude did not return any usage window for this account." in `body-sm` `text.secondary`. This is a successful read, so the footer shows "Checked 1 min ago" (A103). |
| Signed out | The account has no usable sign-in (pv96 failure kinds missing credentials, and a second 401 after a completed sign-in refresh, A114). Ring: track only. Popover: "Signed out. Sign in to Claude on This PC to see usage." and the footer link becomes "Open accounts" (D-AC-01). Ring name: "Claude signed out". |
| Warning | A window with 20 percent or less left (80 percent or more used): the bar and the ring arc keep the agent's colour; the warning dot shows on the ring; the trailing text turns `status.warning.fg` after a 12 px triangle-alert glyph (A119). |
| Error | While the last good values are no older than the ACC-15 cache limit (30 min, 24 h for rate-limited data): those values with their bars, then a row with octagon-alert 12 px, `space.1` gap, and "Could not read usage. Showing the last value." in `body-sm` `status.danger.fg`; footer "Checked 12 min ago" shows the age of the last good read. Past the limit the values are dropped: no bars, the row reads "Could not read usage.", and the footer has no "Checked" (A103). The core keeps the last good windows and their read time for this. |
| Refreshing sign-in (A114) | The stored access token expired and the agent's CLI is refreshing its sign-in. There are two cases with the same look: a live session of that account exists and its own CLI rotates the credentials, so the service waits and reads again; or no session is live and the service starts the vendor CLI in the background once to rotate them. This is neither Error nor Signed out, and no copy promises a time. While the last good values are no older than the ACC-15 cache limit, they show with their bars in the colours they were read with. Below them is a row: a spinner arc at `size.icon.xs` (12 px) in `text.secondary`, turning at `duration.spinner` with `ease.linear`, then a `space.1` gap and "Refreshing sign-in. Showing the last value." in `body-sm` `text.secondary`. The footer shows "Checked 12 min ago", the age of the last good read. Past the limit there are no bars, the row reads "Refreshing sign-in." and the footer has no "Checked". When the refresh completes, the core reads usage again and the new values replace the old ones. If that read gets a second 401, the state becomes Signed out (footer link "Open accounts"), which drops the values. Any other failure (network, server) becomes Error, which keeps the last values under A103. These are usage states only: a 401 never changes the account's own state on D-AC-01. Disconnected host wins over this state, because nothing about the host is known then. |
| Disconnected host | The last values; bar fills in `text.tertiary`; footer "Last known state, 5 min ago". |
| Over the limit | Used at or above 100 percent, or the vendor marks the window `limited`: the bar has no fill and its track border is `usage.ring.limit`; the trailing text reads "Limit reached" in `body-strong` `status.danger.fg`; the ring has no arc and shows the limit dot (A106). |

Refresh (A104). The footer's "Refresh usage" button calls `usage.refresh` for this provider and its active account. It is the only refresh control besides the usage page (D-AC-06); the row menu gets none. The core applies the ACC-15 debounce, so the button never disables itself to enforce it.

| Popover state | Refresh button |
|---|---|
| Default, Warning, Over the limit, Empty, Unavailable, Error | Shown and enabled. |
| Refreshing (a refresh is running and values are already shown) | Values stay; the button shows its loading state (spinner replaces the icon after 200 ms) and is disabled; "Checked" reads "Checking…". |
| Loading (no value yet) | Shown in its loading state, disabled. |
| Signed out | Hidden; the footer link is "Open accounts". |
| Disconnected host | Shown and disabled; tooltip "Host disconnected". |
| Refreshing sign-in (A114) | Shown and disabled, with the normal icon (not the loading state: the CLI is refreshing the sign-in, `usage.refresh` is not running); tooltip "Refreshing sign-in". The footer link stays "Open usage page". |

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
| Gentle Shell | one monthly window per model from its gateway, with the most used model as the headline (A116) |

## Gentle Shell usage (A116, 2026-11-30)

Gentle Shell reports usage through the gateway its API key belongs to. The gateway gives a monthly token allowance per model: one named window per model, with a percentage and a reset date. It also names the most used model as the headline.

- Ring: the mark is the shared AgentIcon for Gentle Shell, the rose, at 16 px in its own colours. It is never tinted and never called or drawn as Pi. The arc uses Gentle Shell's own colour from its package (A119: #FF2E8A in both themes), not a slot; there is no new token. The arc shows the headline model's window, so warning and limit follow that window.
- Ring name: "Gentle Shell usage, GLM-4.6: 18 percent left, resets December 1".
- Popover title: "Gentle Shell usage". There is no plan name unless the gateway reports one.
- Windows: one block per model, labelled "Monthly, <model name>" with the model name exactly as the gateway reports it, following the per-model pattern "Weekly, Fable". The headline model comes first, then the others in the gateway's order. At most 4 bars are shown; the rest are counted ("2 more on the usage page"). Each block follows A102 and A106: what is left ("18% left"), a bar that drains, and the warning and limit colours.
- Reset line: when the reset is more than six days away, it reads as a date: "Resets Dec 1" (the short month and day in the app's locale). This applies to every provider's monthly window, not only Gentle Shell.
- No key configured: Gentle Shell has no gateway key on the host, so there is nothing to read. This is not an error. No ring shows in the rail, and the usage page (D-AC-06) lists Gentle Shell with "Usage is not reported for Gentle Shell on This computer." in `body-sm` `text.secondary`, with no action.
- Key refused: the gateway refuses the key. The ring is track only, with no dot, and its name is "Gentle Shell usage: key refused". The popover shows "The gateway refused the API key, so usage can't be read." in `body-sm` `text.secondary`, with no bars. A refused key is a successful check, so the footer shows "Checked 1 min ago". Refresh usage is shown and enabled, because the person may fix the key outside MassOrca. The footer link stays "Open usage page", not "Open accounts": MassOrca keeps no account for Gentle Shell (A115). There is no Refreshing sign-in state (A114), because an API key cannot be refreshed.
- Whole reads only: when any metered model cannot be read, the whole read has failed. The popover never shows some models while hiding a broken one: it is the Error state (A103), with the last good values while they are within the cache limit, and the error row after them. A model with no allowance is not metered, so it is not listed and not counted in "2 more on the usage page". When no model has an allowance, it is the Not reported state.
- Loading, Disconnected host and Over the limit follow the shared rules above.

Artboard: `sh-usage-popover`, cases "Gentle Shell: monthly allowance per model" and "Gentle Shell: key refused".

## Antigravity usage (A118, 2026-11-30)

Antigravity's credential lives in the OS keyring, so MassOrca reads usage by running Antigravity's own usage command on the host, and shows what it returns. MassOrca has no step that refreshes Antigravity's sign-in, so the Refreshing sign-in state (A114) does not apply.

- Ring: the shared AgentIcon for Antigravity at 16 px in its own colours, never tinted. The arc uses Antigravity's own colour from its package (A119: #4285F4 in both themes); there is no new token.
- Popover title: "Antigravity usage". The windows are "5-hour window", "Weekly window", then the named buckets in the order the command returns them, labelled with their names. At most 4 bars show and the rest are counted. Each block shows what is left and a bar that drains (A102, A106). A reset more than six days away reads as a date (A116).
- Reading: the first read is the Loading state (placeholder blocks, A103); later reads are the Refreshing state of A104 (values stay, the button is busy, "Checking…"). No copy promises a time. Refresh usage runs the command again.
- Antigravity not installed on the host: not an error. No ring shows, and the usage page (D-AC-06) says "Antigravity is not installed on This computer, so usage is not reported." in `body-sm` `text.secondary`, with no action.
- Version too old: older versions can only report usage by spending the person's allowance, and MassOrca never does that. The ring is track only, with no dot, and its name is "Antigravity usage: update Antigravity to read usage". The popover shows "This version of Antigravity can't report usage. Update Antigravity to read it." in `body-sm` `text.secondary`, with no bars and no update button. The check succeeded, so the footer shows "Checked 1 min ago"; Refresh usage stays enabled, for after the update; the link is "Open usage page".
- Signed out: the shared Signed out state, with "Signed out. Sign in to Antigravity on This computer to see usage." Until Antigravity accounts are built, the footer link is "Open usage page", not "Open accounts", and Refresh usage stays shown and enabled, because the person signs in outside MassOrca. Once accounts are built, it follows the shared Signed out row.
- Error, Disconnected host, Warning and Over the limit follow the shared rules above.
- Account label (A123): once phase 1 accounts ship, the host usage entry (account id `host`) takes the email of Antigravity's sign-in as its account label on the usage page and in overflow rows, and A120 merges the same email across hosts. Until the email is known, it stays "on This computer".

Artboard: `sh-usage-popover`, cases "Antigravity: 5-hour, weekly and a named bucket" and "Antigravity: version too old".

## Agent colour (A119, 2026-11-30)

Each agent's ring and bars take that agent's own colour, the same source the effort bars of the model picker use, so an agent reads the same everywhere. The colour carries no state. State is carried by the dots, the popover glyphs and the limit colour.

**Source, in this order:**
Where the colours come from: the ring knows its account's kind id (`AccountUsage.kind`) and looks up the same per-kind `AgentBrand` map the effort bars use. The ring's own host comes first, with its installed package and then its catalogue listing; the local catalogue is the fallback, for a kind that host does not list. No wire change is needed.

1. **Declared brand colours.** These are the agent package's `listing.banner.colors` (first and second), the values the effort bars use (the desktop's `AgentBrand`): Claude #D97757 and #B5532F, Codex #4B5563 and #9CA3AF, Antigravity #4285F4 and #34A853, Gentle Shell #FF2E8A and #FF8CC2. The ring and the bars use one solid colour, never the gradient: a 2 px arc cannot carry a gradient legibly, and GPUI draws the arc as one stroked path. Per theme, the colour is the first of the two declared colours that has at least 3:1 on both `surface.frame` (the ring) and `surface.overlay` (the bars). V12's floor applies. When neither passes, the first colour is fitted: its OKLCH lightness moves in steps of 0.01, darker in the light theme and lighter in the dark theme, keeping hue and chroma, until both ratios pass. An agent that declares one colour uses it, fitted if needed.
2. **A colour derived from the icon**, for an agent that declares none. It is computed once per icon asset, so every build gets the same colour:
   - A PNG mark (Antigravity, Gentle Shell): decode it with the `image` crate, scale it to 64 x 64 and drop pixels with alpha below 0.5. An SVG mark is not rasterised: its literal `fill` and `stroke` colours are read from the SVG text, each weighted by how many times it occurs, and `none` and `currentColor` are ignored. An SVG drawn only in `currentColor` has no colour of its own, so it falls to step 3.
   - Convert the rest to OKLCH, and drop pixels with chroma below 0.06 (greys, black, white).
   - Sort the remaining pixels into 12 hue bins of 30 degrees, starting at 0. Each pixel weighs its chroma.
   - Take the heaviest bin; ties go to the lower bin.
   - The colour is the mean OKLab of that bin's pixels, then fitted to the 3:1 floor as above.
   - Derivation is refused when chromatic pixels are under 15 percent of the opaque ones (a single-ink or near-grey mark, such as Cursor's). It is also refused when the derived colour, in either theme, is within a ΔE OK of 0.10 of `usage.ring.warn` or `usage.ring.limit` in that theme. The colour then falls to step 3.
3. **Slots 1 to 6.** `usage.ring.1` to `usage.ring.6` are assigned in order of first use, as before. Two agents never share a slot while both show.

**Declared colours near the state colours.** Claude's orange sits near an amber warning and Gentle Shell's pink near the red limit. Declared colours are kept because they are the brand, so the state never relies on hue alone:
- **Warning** (20 percent or less left): the arc and the bar keep the agent's colour. The warning shows as the warning dot on the ring (`usage.ring.warn`, `size.indicator.dot`). In the popover, the trailing "18% left" turns `status.warning.fg` and is preceded by a triangle-alert glyph at 12 px (`size.icon.xs`), `space.1` before the text. Neither the arc nor the bar turns amber any more, so an orange brand can never read as a warning, and the warning never depends on telling orange from amber.
- **Limit** (5 percent or less left): the arc and the bar turn `usage.ring.limit`, and the limit dot shows. In the popover, the trailing text turns `status.danger.fg` and, from 5 down to 1 percent left, is preceded by an octagon-alert glyph at 12 px; "Limit reached" at 0 left has no glyph (A120 clarification). At 0 left the ring is the empty track with the limit dot, and the popover reads "Limit reached" (A106).
- **For people who do not tell hues apart**, the cues are shapes and words, not colour. A dot on the ring means "look at this", and the popover glyph names which state it is (triangle for warning, octagon for limit). A limit arc is also at most 5 percent long. The ring's accessible name carries the number. The dot is enough on the ring, because the popover and the name carry the level, so the arc does not change pattern. Every dot (warning, limit, danger) gets a 1.5 px outline in `surface.frame`, drawn as a slightly larger circle under it, so a red dot reads on a pink mark such as Gentle Shell's rose and an amber dot reads on an orange mark.

**Bars:** the popover bars take the same colour as the ring, with the same warning and limit rules. Extras never take it: they stay `text.secondary`, as before.

**Grey brands (Codex).** Codex declares greys. In the dark theme #4B5563 fails on `surface.frame` (2.3:1), so the ring uses #9CA3AF: 6.8:1 on the frame, 6.0:1 on the overlay, and 4.5:1 against the track #3a3a40. In the light theme it uses #4B5563: 6.5:1 on the frame, 7.6:1 on the overlay, and 4.9:1 against the track #cfcfd8. The arc reads against the grey track by lightness, and both themes pass, so no fallback is needed. A grey that failed would be fitted by lightness like any declared colour.

**Chosen colours today:**
- Dark theme: Claude #D97757 (5.5:1 on the frame), Codex #9CA3AF (6.8), Antigravity #4285F4 (4.8), Gentle Shell #FF2E8A (4.9).
- Light theme: Claude #B5532F (4.3:1, because #D97757 fails at 2.7), Codex #4B5563 (6.5), Antigravity #4285F4 (3.1), Gentle Shell #FF2E8A (3.0).
- No fitting is needed for these four.

**Tokens:** `usage.ring.1` to `usage.ring.6` stay as the fallback palette. `usage.ring.warn` becomes the warning dot only, and `usage.ring.limit` stays the limit arc, bar and dot. `usage.ring.track` is unchanged. No per-agent token is added: the colour comes from the package.

Artboard: `sh-usage-popover`, case "Agent colours" first in each theme. Every agent case uses its own colour, and Gemini and Cursor show the fallback.

## Usage across hosts (A120, 2026-11-30)

The rail shows the usage of this computer and of every connected host. An account that is the same on two hosts shows once. In server mode the server sends its usage rows to the local client, which draws them like its own.

**Which hosts feed the rail.**
- This computer, plus every paired host that is connected. It is not limited to the host selected in the sidebar: usage belongs to the account, not to the place being looked at.
- A paired host that is unreachable keeps its rings with the Disconnected host state (arc and bars in `text.tertiary`, name ending "last known 5 min ago") while its last values are within the ACC-15 cache limit (30 min, 24 h for rate-limited data). Past that its rings go away. A host that is unpaired or removed contributes nothing.
- A host's rows come from that host's `usage.list`. The desktop merges nothing it cannot prove.

**The same account on two hosts is one ring.** The service gives each usage row a stable identity, the same on every host for the same vendor account, with no email or vendor id readable in it. Rows with the same identity are one ring.
- What it shows: the freshest good reading among those hosts. A good reading is a successful read with windows, or a tokens-only read. If no host has a good reading within the cache limit, the ring follows Error (A103), using the newest last good value from any host. A failed or signed-out read on one host does not override a good reading from another; it shows only on the usage page.
- Where it lives and where it was read: a merged ring has a caption under the header, "Used on This computer and build-01. Read on build-01.", in `caption` `text.tertiary` (it may wrap to two lines). The footer keeps "Checked 1 min ago", the age of that reading, so the footer never grows. An account only on another host has no caption, because its title already names the host (below).
- Refresh usage asks every connected host that has the account to read it again; the freshest good reading wins.
- The ring's name adds nothing for a merged account: "Claude usage 38 percent left, resets in 2 days".

**Different accounts are separate rings.** Two rows with different identities are two rings, even of the same agent, with the same agent colour (A119).
- An account that is only on another host carries the host in its popover title ("Claude usage, build-01") and in its name ("Claude usage on build-01, 38 percent left, resets in 2 days"). The ring itself gets no badge: the rail stays a row of marks and arcs, and the popover tells.
- Two different accounts of the same agent on this computer are told apart by the account's label as the account list shows it (D-AC-01): "Claude usage, Work". If two rings would read the same, the host and then the label are both used: "Claude usage, build-01, Work".
- No email appears in a title, name or tooltip unless the account list (D-AC-01) already shows that email as the account's label.
- Order: rings are grouped by agent, in the order of first use (the same order slot colours use). Within an agent come accounts present on this computer first (merged or not), then accounts only on other hosts, by host name A to Z, then by label.

**Host-level rows** (reserved account id `host`: Gentle Shell through its gateway, Antigravity through its CLI) are per host by nature. They merge by the same identity rule only when the service proves the key or sign-in is the same, by giving both rows the same identity. Otherwise there is one ring per host, and the one on another host carries the host as above ("Gentle Shell usage, build-01"). The one on this computer carries no label.

**Overflow.** The usage rings sit in the rail's bottom group, between the theme toggle and Settings. As many rings show as fit, at least two; at the minimum window height that is four. The rest go behind one more rail button, the overflow ring:
- It is a 32 px `usage.ring.track` circle with the count "+3" centred in `caption` tabular `text.secondary`. It has no arc.
- It shows the warning or limit dot when any hidden ring has one, the worst one winning, so a hidden limit is never silent.
- Which rings are hidden follows the order above. A ring never jumps ahead because it reached a threshold, so the rail does not reshuffle.
- Hover or click opens the overflow popover (`layout.popover.width.sm`), one 32 px row per hidden ring: the 16 px mark, the title without "usage" ("Codex, build-01") in `body-sm` `text.primary`, and at the trailing edge the most used window's "38% left" in `body-strong` tabular, with the warning or limit glyph and colour as in A119. A tokens-only ring shows its token count instead.
- A row opens that ring's own popover in place, with a back button (chevron-left, "Back") at the start of its header. Esc goes back, then closes. The footer link "Open usage page" stays.
- The overflow ring's name: "3 more usage rings", plus ", one at its limit" or ", one in warning" when a dot shows.

**Usage page (D-AC-06).** The page lists accounts per host: This computer first, then connected hosts A to Z, then unreachable hosts with their last values.
- A merged account has one full card, under the first host section it appears in (This computer first). The card holds its bars, a line "Also on build-01", and one compact per-host line for each host: the host name, then "Checked 1 min ago", or that host's own failure ("Signed out", "Could not read usage") in `caption` `text.secondary`.
- The other host's section has a one-line reference instead of a second card: the 16 px mark, "Claude, same account as on This computer", in `body-sm` `text.secondary`, which scrolls to the card.

**Limit glyph (A119, clarified).** The octagon-alert goes before "N% left" from 5 down to 1 percent left. "Limit reached" (0 left) has no glyph: the danger colour and the word carry it, as in the approved frames.

Artboard: `sh-usage-hosts`.

## Behaviour

Opening and closing (A102):

- Hover is the rule: pointer over the ring opens the popover after `duration.tooltip-delay`, without moving focus. Moving onto the popover keeps it open. Leaving both the ring and the popover closes it after `duration.base`. While it is open from hover, the ring shows the hover fill, not the selected fill.
- Click also opens it, pinned: it stays open when the pointer leaves, and the ring shows `fill.selected.frame`. A second click on the ring, a click outside or Esc closes it.
- Keyboard: Enter or Space on the focused ring opens it pinned and moves focus to the "Open usage page" link. Esc closes it and returns focus to the ring. Tab out of the popover closes it.
- Only one usage popover is open at a time; hovering another ring replaces it.

Other:

- Motion: the popover fades and moves 4 px over `duration.fast` with `ease.enter`. A changed value sweeps the arc and the bar over `duration.base` with `ease.standard`. Loading turns at `duration.spinner` with `ease.linear`. Reduced motion: the popover appears instantly and values change instantly; the loading spinner keeps turning (4.7).
- Accessibility: the ring has role `progressbar`, value 0 to 100 as the percentage left, with the name carrying the numbers: "Claude usage 38 percent left, resets in 2 days" (A106). The popover is a dialog named "Claude usage"; each bar is a `progressbar` whose value is the percentage left, named "5-hour window 38 percent left, resets in 2 hours 10 minutes"; a tokens-only block is plain text named "Weekly window 297k tokens, limit not reported". Announce only when a threshold (20 or 5 percent left) is crossed, as a polite status. Entering Refreshing sign-in is not announced; when that refresh fails into Signed out, announce "Claude signed out" as a polite status (A114).
- Responsive: fixed size.
- Extensions: an extension may ask for a usage slot through the model picker (contribution point 12). Its colour comes from its package's declared brand colours, else from its icon, else from slots 1 to 6 in order of first use (A119).

## GPUI notes

Draw the track as a stroked circle and the arc as a stroked path from 12 o'clock with round caps. Precompute the arc path per whole percentage, or draw it in a canvas element. Do not use a conic gradient or blur. The provider mark is the shared AgentIcon at 16 px in its own colours. The dots are 6 px solid circles drawn in the overlay layer at the mark's top-right corner.

Popover bars are two rounded rectangles (track, then fill with the same radius, clipped to the track). Use the shared hover-popover helper: open on hover after the delay, keep open while the pointer is over the trigger or the popover, close after `duration.base`; a click sets the pinned flag.

## React Native notes

On the Android host card, draw the ring with `react-native-svg` (`Circle` with `strokeDasharray` and `strokeLinecap="round"`), 32 dp with a 2 dp stroke. The ring is display-only: it is not focusable, and the host card is the 48 dp target. Give the card `accessibilityRole` "progressbar" or a text value with the same name as desktop. Do not use gradients.

## Desktop and Android differences

Desktop: an interactive rail item with a popover, and the full view at D-AC-06. Android: a read-only meter on the host card, with detail at M-AC-01, which uses the same window bars.

## Copy

- Name: "Claude usage 38 percent left, resets in 2 days"; tokens only: "Claude usage: 297k tokens this week, limit not reported".
- Popover title: "Claude usage" (the provider's name). Window labels: "5-hour window", "Weekly window". Values: "38% left", "Limit reached", "297k tokens" (A106). Reset lines: "Resets in 2 h 10 min", "Resets Monday 09:00". Footer: "Checked 1 min ago", "Open usage page".
- The plan name shows only when the provider reports it.
- Unavailable: "Usage unavailable". Empty: "Usage not reported". Tokens only: "Limits were not reported, so only token counts show.". Error: "Usage could not be read. Last value 38 percent left"; in the popover "Could not read usage. Showing the last value." Refreshing sign-in (A114): names "Claude usage 38 percent left, refreshing sign-in" and "Claude refreshing sign-in"; popover "Refreshing sign-in. Showing the last value." and "Refreshing sign-in."; Refresh tooltip "Refreshing sign-in"
- Threshold announcements: "Claude usage: 20 percent left", "Claude usage: 5 percent left", "Claude usage: limit reached". Failed sign-in refresh: "Claude signed out".

## Token gaps and open points

Token gaps: none. Where the artboard CSS differs from a token, the token wins (A103): captions are `caption` (11 px on desktop), the popover radius is `radius.lg` (8 px), the error icon-to-text gap is `space.1` (4 px). The ring is `size.usage.ring` on both platforms, the dots are `size.indicator.dot`, the popover is `layout.popover.width.sm`, and the bars use `size.progress.height` and `progress.track`.

Open points:
- A106 counts what is left; the thresholds stay on what is used (80 and 95 percent used, 20 and 5 percent left). The usage page (D-AC-06, A122, `sh-usage-page`) follows it; the Android host card (M-HM-02) follows it when it is drawn.
- Double arc (5-hour inside, weekly outside) comes from the pv96 build only. The owner decides whether v1 shows one arc or two.
- Provider marks in full colour (pending-owner-review item 32). A102 applies full colour now, matching Avatar; if the owner chooses single-ink marks, only the mark asset changes.
- The thresholds (80 and 95 percent) follow design-system section 2.12. D-AC-06 uses the same thresholds (A122).
