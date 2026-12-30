---
name: cc-lb Admin Web
description: Instrument cluster for a multi-provider quota pool
colors:
  bg: "#1c1e20"
  bg-sub: "#26282b"
  panel: "#1c1e20"
  panel-strong: "#26282b"
  input-bg: "#26282b"
  toast-bg: "#26282b"
  border: "#2f3033"
  border-strong: "#74767a"
  border-row: "#2f3033"
  progress-track: "#3a3c40"
  text: "#edeeee"
  text-muted: "#c0c1c3"
  text-faint: "#a3a4a6"
  text-disabled: "#8b8d90"
  border-disabled: "#4a4c4e"
  accent: "#ccddee"
  accent-hover: "#dceaf8"
  accent-text: "#a9c6e3"
  accent-ink: "#181a1c"
  ok: "#c0c1c3"
  traffic-success: "#67d69c"
  traffic-success-text: "#67d69c"
  warn: "#f0b429"
  warn-text: "#f0b429"
  danger: "#ff8a7e"
  danger-text: "#ff8a7e"
  danger-solid: "#c7372c"
  danger-solid-hover: "#b02f25"
  neutral: "#939495"
  series-5h: "#63b1f9"
  series-7d: "#cd5cac"
  series-1mo: "#a896eb"
  series-fable: "#bbe75f"
  series-sonnet: "#629092"
  series-opus: "#91745d"
  series-overage: "#a3a5a8"
  series-cache-read: "#24c27d"
  series-cache-create-5m: "#e48d28"
  series-cache-create-1h: "#cc612e"
  series-input: "#96a6bb"
  series-output: "#997fde"
  series-latency-downstream: "#c56f9b"
  series-latency-cclb: "#5d98f4"
  series-latency-net: "#6f9436"
  series-latency-wait: "#6dd9d6"
frames:
  /: document
  /providers/$provider: document
  /upstreams: split
  /principals: split
  /connect: document
  /federation: split
  /logs: console
  /audit: console
  /plugins: document
  /access: document
  /settings: document
typography:
  display:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "1.625rem"
    fontWeight: 500
    lineHeight: "2rem"
    letterSpacing: "-0.015em"
  headline:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "1.375rem"
    fontWeight: 600
    lineHeight: "1.75rem"
    letterSpacing: "-0.01em"
  title:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "1rem"
    fontWeight: 600
    lineHeight: "1.5rem"
    letterSpacing: "0em"
  body:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: "1.25rem"
  label:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 500
    lineHeight: "1.125rem"
    letterSpacing: "0em"
rounded:
  xs: "2px"
  sm: "6px"
  md: "8px"
  lg: "10px"
spacing:
  "1": "4px"
  "2": "8px"
  "3": "12px"
  "4": "16px"
  "5": "20px"
  "6": "24px"
  "8": "32px"
  "10": "40px"
  "12": "48px"
  "16": "64px"
---

# cc-lb Admin Web Design System

`bun run check:ui` (`../scripts/check-web-ui.mjs`) checks tokens, primitives, paths and routes against this file. It owns visual tokens, component rules and what each route must show.

## 1. Owner's rules

These win over everything below.

- **No needless sentences.** Labels, values, states and actions carry the page. No line says what a page or section is for, no hint repeats its label, and a deleted sentence does not move into a help icon. A sentence stays only if its loss leads to a wrong or irreversible action, lost access or money, or a misread number.
- **Red means not serving now**, a failed request, or a destructive action. Amber means it will stop soon or is nearly full. Everything else is neutral. A limit is never red, not even at 100%.
- **A fault is told once.** A short state ("Sign-in rejected") marks the list row and the header; the explanation and the code live only in the section that fixes it. In the header, the action word stands beside the state as a link. Counts in the navigation are quiet and the browser tab shows none.
- **Tokens and cost are visible on arrival**, with their composition, wherever they matter. Never behind a click.
- **Quota windows of one pool share one chart**, so their course can be compared at one glance.
- **Nothing becomes unreachable** when it moves, and existing links keep working.

Also:

- **Quota wording**: always **used** (`N% used`), never `left`; never invert a quota chart. A balance or a grant may say what is left.
- **Exceptions only**: omit healthy and default labels (`Active`, `Enabled`, `Any model`). A normal state that must be named is green (`Live`, `Healthy`, `OK`).
- **Brand mark**: `BrandMark` (`src/components/layout/BrandMark.tsx`), two facing brackets in `text` with one `accent` lane. Flat, 16px at least. Master assets live under `../assets/brand/`. The brackets are the logo, not a decoration for other elements.

## 2. Colours and data semantics

Night (`:root`, `[data-theme="dark"]`) is the default; Day (`[data-theme="light"]`, or `system` on a light OS) swaps the surfaces (`src/index.css`). Never use raw Tailwind palette classes (`text-red-*`, `zinc-*`, or `text-white` except on `danger-solid` in `src/components/ui/primitives.tsx`) or hex literals in TSX.

- **Contrast**: text at least 4.5:1 on every surface it can sit on, including the selected fill and its hover. Accent marks and control edges at least 3:1. `text-disabled` stays lower on purpose.
- **Accent**: silver at night, deep ink by day. For the brand lane, **one `primary` button per view**, focus outlines, "on" switches, the mark of the current place, and links (`accent-text`). Never for data.
- **Token and cost segments** (`src/components/ui/usage/sliceColors.ts`, `src/components/ui/usage/costCategories.ts`), always in this order: cache read (green), cache write 5m or 30m (amber), cache write 1h or 12h (burnt orange), uncached input (slate), output (violet). A cost without a split is neutral.
- **Quota windows** (`src/lib/colors.ts#getWindowColor`): `5h` sky, `7d` magenta, `7d_fable` lime, `1mo` violet, legacy windows muted, unknown neutral. One window has one colour in every swatch, meter, line and legend, and its name stands beside it. Nothing else uses these colours: not models, not providers, not the percentage.
- **Latency segments**: `--color-series-latency-{downstream,cclb,net,wait}` differ in lightness and hue. `Live session` is neutral: it is open connection time, not latency.
- **Session chips and request kinds** (`src/lib/colors.ts`, `src/lib/requestKind.ts`) use fixed hues outside the warning and danger bands.
- **Limits** (`src/lib/quotaSeverity.ts`):
  - `formatQuotaPercent`: whole percents (`<1%` above zero, `99%` until exhausted, `—` without a reading).
  - `limitSeverity`: amber with a warning icon from 90% used, neutral below. Even pace is the upright mark on the meter; running ahead of it never warns by colour.
  - A list row marks only its most urgent window. A stale reading keeps its number and says how old it is.
  - A pool counts only upstreams that are serving. The server decides this, and the page shows the server's figures.
  - **Credits**: whole balance with a `Coins` icon, never `%` or dollars. Hidden when the account has none.

## 3. Typography

`@theme` in `src/index.css` defines all type roles in `rem`, with tabular figures. Text must stay readable and unclipped at 200%.

| Role | Size / line / weight | Usage |
|---|---|---|
| `text-display`, `text-figure` | 26 / 32 / 500 | Single headline figures |
| `text-title-page` | 22 / 28 / 600 | `PageHeading` `h1` in the top bar, detail pane `h2` |
| `text-title-region` | 18 / 28 / 600 | Section `h2` over a full-width rule on Overview and provider pages |
| `text-title-section` | 16 / 24 / 600 | Section `h2`, dialog and drawer titles |
| `text-title-card` | 14 / 20 / 600 | Sub-headings, empty states |
| `text-body` | 14 / 20 / 400 | Copy, table cells |
| `text-body-sm` | 13 / 18 / 400 | Secondary text |
| `text-label` | 13 / 18 / 500 | Form and metric labels |
| `text-caption` | 12 / 16 / 500 | **12px floor**: table headers, timestamps, badges |
| `font-mono text-data` | 12 / 16 / 400 | Only strings people copy or compare (IDs, models, paths, code) |

- No weight of 700 or more, no `text-[11px]`, no uppercase labels, no small text above a heading. Sentence case everywhere. No `font-mono` for times, durations, names or prose.
- **Page title**: the shell's top bar shows it; pages only name themselves through their frame or `EntityList`. Full-screen states without a shell (sign-in, shell failure) render `PageHeading` themselves.

## 4. Layout

4px grid. `src/components/ui/PageFrame.tsx` defines three frames; `bun run check:ui` and `e2e/ui-invariants.spec.ts` enforce:

- **Frames**: **FR1** Exactly one `DocumentFrame`, `ConsoleFrame` or `SplitFrame` per route; no `className`, `style` or outside `h-shell` / `max-w-[90rem]` / `max-w-[120rem]` shells. **FR2** Declare the frame in the YAML `frames:`. **FR3** Pages have two widths and one left edge, centred beside the menu, with `16 / 24 / 28px` side padding (phone, `md`, `lg`). `wide`, the default, holds at most `1440px` of content: every list, table, dashboard, detail and settings page. `width="narrow"` holds `860px`: pages for one task (`/connect`, adding an identity provider, route states). Nothing fills the window. Inside a frame blocks take the full width; only form columns and single fields stop earlier, at `max-w-form`, and running text at `max-w-[65ch]`. **FR4** Top insets: document `16 / 24 / 28px`, console `16 / 20px`, split `0`.
- **Headers**: **H1** One `<h1>` per screen, rendered only by `src/components/layout/PageHeading.tsx`, on the frame's left edge. **H2** A `PageHeader` without description or actions renders nothing. **H3** A `back` control takes its own row above the content.
- **Tabs**: **T1** At most one page-level `DocumentFrame.tabs` bar, first in the page. **T2** Tabs wrap onto a new line; they never scroll sideways or fade out. **T3** `20px` from the bar to its panel. **T4** Every tab bar has the same look and height (`44px`, `32px` from `lg`). **T5** Switching moves neither the bar nor the tabs. **T6** Tabs inside a section take no trailing link. **L1** `PageFrame` renders at most one cross-route `trailingLink`, a router `<Link>`. **L2** `TAB_TRAILING_LINK_CLASS` is as tall as a tab.
- **Scroll**: **S1** `data-scroll-policy` (`page`, `panes-when-roomy`, `panes-always`) says what scrolls. On Logs and Audit only the rows scroll while they keep `15rem` (`23.5rem` as cards) and the window is at least `500px` high; otherwise the whole page does, never both. In a split frame list and detail scroll on their own and the page does not. **S2** Pinned headers and footers stay fixed. **N1** No page scrolls sideways at `320` to `2200px`. A box that scrolls inside a page hands the wheel on at its end, is focusable and has a name.
- **Dialogs (`D1`–`D6`)**: **D1** Every dialog is a `Modal`, `ConfirmDialog` or `Drawer` from `src/components/ui/primitives.tsx` (exempt: `src/components/CommandPalette.tsx`), with the closed `size` prop and no own `max-w-*` or `min-h-[Nrem]`. `Drawer` comes from the right, or with `side="bottom"` from below. **D2** `DialogViewport` centres it; it never leaves the window. A long name wraps in the title, the text and the buttons. **D3** Header, body and footer are slots; only the body scrolls. **D4** Each step of a wizard starts at its top and is as tall as its content. **D5** Only `opacity` and `transform` animate, 150ms. **D6** A title, a close button (`44px`, `32px` from `lg`), and no way to close it while a change is being saved.
- **Sections**: `PageSection` in a `SectionStack` (`src/components/kit/PageSection.tsx`): a heading over a full-width rule, no box, and clearly more space above a section than inside it. Settings and details use `Section` without a rule. Never a card inside a card.
- **Surfaces**: ground, then the sheet, then `surface-raise` for wells and controls, then `surface-overlay` for menus and dialogs. No blur, glow or gradient. Radii: `xs` 2px bars and tags, `sm` 6px controls, `md` 8px notices, `lg` 10px sheet and dialogs.
- **Responsive**: check `390`, `768` and `1440px`, and `390px` with 200% text. Phones rearrange and never drop facts. Tables become cards or move columns to a second line; status text is never cut off.

## 5. Components

Shared pieces live in `src/components/ui/` and `src/components/kit/`. The UI SDK handles headless behaviour; cc-lb owns the look. Do not add a second version of any of them.

- **Selected place**: a tinted fill, full ink and one accent mark: an upright at the start of a stacked place (rail, list row, tile, table row), an inset rounded line under a place in a row (tab, range, phone bar). Classes `gate` (shell) and `gate-quiet` (page) with `aria-current`, `aria-selected` or `aria-checked`; `gate-across` for the line. Selecting never moves the layout. Rest, hover, pressed and selected differ.
- **Toggles are not places**: `Errors only` and `Live` use `aria-pressed` and no accent line.
- **Section header**: title, then status or count, then on the right the action or link. Never nest a button in a heading. No full-width row for a single secondary link; attach `SECTION_LINK_CLASS` links to their section.
- **`HelpIcon`**: only where a number or term cannot be read correctly without it. One per label. A caveat about a figure (upstreams not read, an old reading) stays neutral; `warn` is for risky choices.
- **Search**: `SearchInput` is the only search field; its X and Escape clear it. `NoMatches` is the only empty result of a list, with one button that clears everything.
- **Rows** with an address are links. Selecting text opens nothing, a second click of a double click closes nothing, and a row selected from elsewhere scrolls into view.
- **Toasts** name the object first (`Warm-up for X is off`), sit bottom right and rise above anything marked `data-toast-clear`. A new Undo replaces the older one with the same `key`, changes back only its own setting and always says how it ended.
- **Links**: `↗` only when a link leaves the site or opens a tab. Accent for what navigates, grey for what edits in place, both `14px` / `500` and at least `24px` high. Names in tables keep the text colour. A link that needs an object opens `⌘K` with the action typed and never picks the first object.
- **Buttons**: `Cancel` is always `secondary`. One `primary` per view, `secondary` by default, `ghost` for the least, `danger-solid` only to confirm. Disabled is a dashed edge with `text-disabled`, never opacity, and says why. Loading keeps the look and the focus and sets `aria-busy`; a switch does the same. A pressed control darkens by one step. Icon-only buttons are `IconButton` with a `label`, shown as its tooltip. Every target is `44px` below `lg` and at least `24px` elsewhere.
- **Choices**: `Select` (never a raw `<select>`), `SegmentedControl` for two to five short options, `RangeControl` for time, `Tabs` for places. `ToggleSwitch` is a native checkbox with `role="switch"`.
- **Values that can change**: `ValueRow` shows label, value and `Edit` when it edits in place, `Open` when it leads to a drawer. Save is available once something changed. A value outside its limits stays as typed and says why. `useDirtyGuard` protects unsaved work.
- **Tables**: one Tab stop per table with arrow keys inside; Enter opens the row. The header is quiet, numbers align right, rows have no chevron. Rows reserve their height while loading.
- **Request rows** (`src/components/ui/RequestEventsTable.tsx`): time, principal, upstream, session, model, status, tokens in and out with the cache hit rate over their stacked bar, cost with its stacked bar, and time taken with its latency bar. The request kind stays in the detail and the filter. Column widths follow the table's width, never its content; Session and Took leave by width only. The status is one short line, "Rate limited 429", and never raises a row; its full words are in the tooltip, the accessible name and the detail. A refusal by cc-lb uses other words than the provider's. Provider pages and upstreams share one list (`src/overview/LatestRequests.tsx`).
- **Live feeds**: new rows enter at the top only while the reader is there and not reading. Otherwise the order holds and `N new` shows without moving anything.
- **`Inspector`**: detail of the selected row, docked beside the feed only where its rows keep one line, else a drawer. Filters and charts above the feed never move when it opens. `Tokens and cost` is open on arrival. Closing hands focus back to the row; filtering from the detail closes it. The open request is in `request=`, also on provider and upstream pages.
- **`EntityList` and `DetailPane`**: list left, detail right, one at a time on phones. Search stays visible; filter and sort live in the URL without their defaults.
- **Limits of several upstreams** share one cell (`LimitCell`): bar, percentage at a fixed width, reset; `Not reported` when missing.
- **Charts**: never another range's bars on an axis, and each day named once. Y-axis `0–100%` for quotas, resets as drops, a gap where readings stopped, one cursor for all windows. Credits get their own small chart, never a second axis. No donuts, no animation.
- **Notices**: errors, conflicts and needed restarts only. Never for a healthy state.
- **Risk**: turning off, deleting, rotating and unlinking ask through `ImpactDialog`, which names what stops, what cannot be restored and any safer alternative; focus starts on Cancel. Changes that can be put back exactly apply at once with `undoToast`. `danger-solid` also confirms what is spent for good. A cap has no default amount, and saving a cap of 0 asks. While it is edited it shows the use in its period, whose use that is, and amber once the amount is at or below it.
- **Failed writes**: say what was not changed (`reportFailure`, `failureText` in `src/lib/errors.ts`), then the server's sentence, never a bare code.
- **Failed reads**: the section that is missing says `Could not load X`, with one Retry that reloads all it shows, never that there is nothing. `LoadFailure` is its one look, `LoadFailureLine` for small ones; neither is red. Reads without a section are named together in one notification (`src/lib/readFailures.ts`). Raw server text never leads; it stays under technical details.
- **Unknown is not zero**: `—` for a value nobody reported.

## 6. Motion, keyboard and touch

- 150ms for hover, focus and dialogs, 200ms for drawers. Animate only colour, opacity and transform. Honour `prefers-reduced-motion`.
- Every stop shows a `focus-visible` outline that no bar covers. Opening a page puts focus on its title, and a button that swaps the view inside a page moves it to that view's title or way back; closing a dialog, a detail or an inline editor returns it to what opened it. Escape, an outside press, Back and leaving ask once for all unsaved editors; an explicit `Cancel` does not ask. Back closes one dialog, drawer, confirmation, popover, menu or select at a time (`useOverlayHistory`; popups through `usePopupHistory`; what opens on hover adds no history entry), goes one step back in a dialog with steps, and means `Keep editing` on a question about unsaved changes.
- **Address**: tabs and opened items add a history entry; filters, sorts, searches and ranges replace it. What two people should see alike is in the URL. A filter belongs to the page that shows it and stays there: no other page inherits or applies it. The browser tab names the open object.
- Nothing depends on hover or colour alone: hover details also open on focus, or stand in the detail. Forced colours keep the current place, switches and meters visible.
- Tooltips hold no controls. Icons are Lucide at `1.75` stroke; no emoji.

## 7. Time, price and history

- **New range**: figures keep the label of the range they belong to until the new ones arrive (`useShownRange`); a spinner stands beside the range control.
- **Numbers** come only from `useNumbers()`, so one locale rules every figure, amount and date.
- **Time**: months and credit grants are dated in UTC. Ages read `4m ago` everywhere (`RelativeTime`). Presets `1h`, `6h`, `24h`, `7d` and, for logs and audit, all time and `Custom` with a calendar. Times follow the zone in Settings, Display. Changing a range keeps the old data on screen and the scroll position. Overview, provider pages, Upstreams and Principals share the last range (`usePageRange`); `/logs` and `/audit` keep their own: Logs opens on `7d`, because all time counts every stored request, and Audit on all time.
- **Cost at list price**: a missing price stays neutral. Some priced requests: the known sum without a sign, with `N unpriced` or `Partly priced`. A leading `+` marks a single request whose total is missing, never a sum. None: `unknown` (`—`). `$0` only when every request is classified. Charts leave gaps for unknown prices, and unknown principals sort last without a share.
- **History**: feeds load older rows while scrolling and keep 500. At that limit they link to Logs instead of claiming the end. A bounded search says `Searched back to <time>`, or `No matches since <time>` when empty, with a click-only `Search older`.
- **Warm-up**: `Healthy` green, `Idle` neutral, `Degraded` amber, `Down` red.

## 8. Route Contracts

What each route must show, in this order.

- **Shell and search** (`src/components/layout/navItems.ts`, `src/components/CommandPalette.tsx`): `/connect` alone, then `/` with its providers (only when there are several), `/upstreams`, `/principals`, `/federation`, `/logs`, then **Admin**: `/plugins`, `/audit`, `/access`, `/settings`. The rail collapses from 224px to 56px (`⌘B`). The phone bar shows Overview, Upstreams, Principals, Logs and More, which lists every page. `⌘K` finds pages, objects, actions, settings and pasted IDs, and offers only what the role may do. Pages a role cannot open keep their place with a lock and answer `PermissionState`.
- **`/`** (`src/routes/index.tsx`, `src/designs/default/OverviewPage.tsx`): one line for upstreams that need action, closed; pool usage per provider in two columns, each with its limits and one chart of all windows; principal usage by provider, whose columns fold into one line per principal when they do not fit. A provider without a subscription says `Billed per token`. With one provider it is that provider's page. Without any upstream it shows the setup steps. The line for upstreams that need action has a fixed place, empty without a problem, and a section shows once those above it have their final height, or after 5 seconds (`Settled`), so nothing moves while data loads; provider pages and `/principals` do the same.
- **`/providers/$provider`** (`src/routes/providers.$provider.tsx`, `src/overview/ProviderPage.tsx`): the same line and pool usage, then traffic with exact figures open, top principals (search in the title row, the list scrolls inside its height), upstreams with every window, latest requests scrolling in their own box.
- **`/upstreams`** (`src/routes/upstreams.tsx`, `src/components/upstreams/page/`): opened to add accounts and change settings. List rows: name, plan or credential type under it, one state of two or three words, windows. Detail: one status line, then two tabs. **Usage**: limits or API usage, then requests. **Connection**: how it signs in, then **Warm-up** and **Linked upstreams** as one row each (`SetupRow`); links about a fault open the tab that fixes it. Vertex **Fallback locations** is a Connection row, off with a custom URL; `global` shows `us, eu` as automatic. A `subscription_only` Muse key says `Muse Code only`; Muse has no warm-up or limit resets. Each fact appears once: email, organization, plan, Vertex project and workload identity workspace are in the header and not repeated below. Connection holds how the upstream signs in with Reconnect, Replace key or Add key always there, the rest of the account and the endpoint; IDs, scopes, raw codes, revision, last applied and where readings come from wait under one closed `Details` at its end (`ConnectionDetails`). `view=` in the address (`requests`, `setup`, `warmup`, `links`, `endpoint`) lands on that part. `Compare limits` shows every limit side by side. Estimated and reported usage are told apart. A workload identity check does not prove that billing recovered. A limit reset is confirmed with what it changes, and an uncertain result is never sent again by itself.
- **`/principals`** (`src/routes/principals.tsx`, `src/components/principals/page/`): opened for cost and keepalive. First tab: total cost, tokens in and out, cache hit and errors; per provider and per model the share of cost with a bar and exact counts; use against each cap; keepalive with money saved, sessions and settings. Then **Policy** (models, upstreams, caps), **Keys and sign-in** and **Routing**. Routing offers `Use subscriptions first`, or `Reuse Gemini cache first` when only Gemini API keys or Vertex are allowed; its help tip says what it affects. `dialog=issue-key` opens the key dialog of the selected principal, `action=issue-key` opens `⌘K` to choose one.
- **`/connect`** (`src/routes/connect.tsx`, `src/components/connect/connectGenerators.ts`): for people adding cc-lb to their own tool, not for admins. Tool picker, one line on how the tool signs in, then the prompt itself with one Copy button. Everything else is closed under **Options**; a value that blocks the copy opens it and is marked at its field. It starts with the default issuer from Federation, else the first that somebody can sign in through, and lists no hidden one. It reads only `GET /admin/v1/connect`, which every role may read, so a link shows everyone the same setup. An issuer with `proxy_header` defaults to the header mode. The page adds no notes to the generated text. The proxy address is the configured one; without it the page, the key dialog and **Add provider** ask for it, and none of them ever shows its own origin. When what decides the default sign-in cannot be read, it offers Retry and no text to copy. The address always names the setup on screen, options included, and a link opens the same one; a bare `/connect` starts from the server's default. Values from a link accept only the characters they need; typed ones that differ from the default are named above the prompt, unusable ones are listed. Muse Code accepts the subscription-only `403`; the checks of other tools never fail on Muse.
- **`/federation`** (`src/routes/federation.tsx`, `src/components/federation/page/`): **Add provider** opens the automated setup, **Add by hand** the form. Tab, step, search and the open provider are in the address. Three numbered steps: provider, what you know, prompt. The prompt covers the identity provider's console and the cc-lb admin API, never asks for a secret and stops for the human at sign-in. It is always shown: a missing or unusable value becomes a placeholder the agent asks about, and an admin URL on plain http is never put into it. List of identity providers and signing keys; detail with rules as sentences, **In Connect** (`Default`, `Offered`, `Hidden`; saved on pick with `undoToast`) and who signed in.
- **`/logs`** (`src/routes/logs.tsx`): opened to watch requests live. One filter field for everything, `Errors only`, range, live state, the chart, the rows. Loaded rows can be ordered slowest or costliest first, unknown costs last. Page, order and `live=off` are in the URL. `Show ±N` drops the filters that exclude the request. Back closes an open request. `Session` matches a client's session with its subagents, `Thread` one thread. `request=` opens one request. Its detail shows `Audio use`, `of which audio` (a subset, never added) and `First response` when the provider reports them. A partly priced total is `+$`, never `$0`.
- **`/audit`** (`src/routes/audit.tsx`): changes by default, as sentences grouped by day, filtered by person, target, type and time. The inspector shows before and after. `entry=` opens one entry; Back closes it.
- **`/plugins`** (`src/routes/plugins.tsx`, `src/components/plugins/`): **Library**, grouped into plugins that choose an upstream and plugins that change a request, each with where it is used; **Defaults for new principals**, which never touch existing ones. Deleting shows every reference first, and uploading a file whose plugin is in use asks before it replaces it.
- **`/access`** (`src/routes/access.tsx`, `src/components/access/`): one line with the policy and its change; **People** with roles and sign-in; **Roles** with permissions and `View as`, which previews a role while actions stay real.
- **`/settings`** (`src/routes/settings.tsx`, `src/components/settings-config/`): places on the left, `ValueRow`s on the right, search over all of them, by name or key (`indexSettings`, shared with `⌘K`). Edits collect in a draft that is reviewed before it is written to the config file; a due restart shows in the navigation. Read-only values say who owns them. When the server refuses a save because only the deployment may change a setting, the review names that setting. A version saved by someone else is handled in the save bar: `Load latest and keep my changes`, or `Discard` with Undo. Provider credentials, history and backup, display. A saved version opens as a list of changes against the current file; `Restore` puts it into the draft; stored secrets and what only the deployment may change stay as they are and are listed under `Not restored`.
