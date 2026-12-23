---
name: cc-lb Admin Web
description: Instrument cluster for a multi-provider quota pool
colors:
  bg: "#161719"
  bg-sub: "#232527"
  panel: "#1c1e20"
  panel-strong: "#232527"
  input-bg: "#161719"
  toast-bg: "#232527"
  border: "#2f3033"
  border-strong: "#6a6c6f"
  border-row: "#26282a"
  progress-track: "#2c2d2f"
  text: "#edeeee"
  text-muted: "#c0c1c3"
  text-faint: "#9d9ea0"
  text-disabled: "#626365"
  border-disabled: "#4a4c4e"
  accent: "#ccddee"
  accent-hover: "#dceaf8"
  accent-text: "#779cc2"
  accent-ink: "#181a1c"
  ok: "#c0c1c3"
  traffic-success: "#67d69c"
  traffic-success-text: "#67d69c"
  warn: "#f0b429"
  warn-text: "#f0b429"
  danger: "#ff6f61"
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
  /federation: document
  /logs: console
  /audit: console
  /plugins: document
  /access: document
  /settings: document
typography:
  display:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "2rem"
    fontWeight: 300
    lineHeight: "2.25rem"
    letterSpacing: "-0.02em"
  headline:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "1.5rem"
    fontWeight: 600
    lineHeight: "2rem"
    letterSpacing: "-0.01em"
  title:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "0.9375rem"
    fontWeight: 600
    lineHeight: "1.375rem"
    letterSpacing: "0em"
  body:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "0.875rem"
    fontWeight: 400
    lineHeight: "1.3125rem"
  label:
    fontFamily: "\"Hanken Grotesk Variable\", \"Hanken Grotesk\", ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif"
    fontSize: "0.8125rem"
    fontWeight: 500
    lineHeight: "1.125rem"
    letterSpacing: "0em"
rounded:
  xs: "2px"
  sm: "4px"
  md: "6px"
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

Mechanical token, primitive, path, and route parity checks run via `bun run check:ui` (`../scripts/check-web-ui.mjs`). This document owns visual tokens, typography, component interaction rules, and route-level UI contracts.

## 1. Identity & Brand

cc-lb admin is an instrument cluster for a multi-provider quota pool. Readability outranks atmosphere; surfaces step up cleanly from a neutral graphite ground with 1px lines and zero blur, glow, or decorative gradients.

- **Quota metric wording**: always **used** (`N% used`), never `left` or `headroom`; never invert quota charts.
- **Let-gate brand mark**: `BrandMark` (`src/components/layout/Sidebar.tsx`) draws two opposing bracket `c` shapes in `text` ink with a single `accent` lane passing through. Flat graphite only; 16px minimum (using the 16-grid snapped variant under 24px). Master brand assets live under `../assets/brand/`.
- **Show exceptions, suppress healthy noise**: omit repeated healthy/default labels (`Active`, `Enabled`, `Any model`) when presence already communicates state; keep explicit live/success/error states in their semantic tones.

## 2. Colors, Severity & Data Semantics

Night (`:root`, `[data-theme="dark"]`) is default; Day (`[data-theme="light"]`, or `system` matching OS light) swaps surfaces cleanly (`src/index.css`). Never use raw Tailwind palette classes (`text-red-*`, `zinc-*`, `text-white` except `text-white` on `danger-solid` in `src/components/ui/primitives.tsx`) or hex literals in TSX; use semantic tokens (`*-text` for text contrast, `/12` for badge fills).

- **Contrast floor (WCAG AA)**: `text` ≥ 13:1, `text-muted` ≥ 6.9:1, `text-faint` ≥ 5.4:1; `accent-text`, `warn-text`, `danger-text` ≥ 4.5:1 across ground, panels, `/12` fills, and `bg-selected`; white on `danger-solid` ≥ 5.2:1; `border-strong` ≥ 3:1; `text-disabled` intentionally ~2.9:1.
- **Accent discipline**: silver with a faint blue whisper (night) / deep ink (day). Reserved strictly for the brand lane, **one `primary` button per view**, focus outlines, switch "on" tracks, active tab underlines, accent badges, and links (`accent-text`). Never on KPI lines, sparklines, chart series, card fills, or selection highlights. Live/connected indicators use green `traffic-success` tokens (`ok`), never accent.
- **Token & cost segments** (`src/components/ui/usage/sliceColors.ts`, `src/components/ui/usage/costCategories.ts`): fixed segment order — cache read (`--color-series-cache-read` green), cache create 5m (amber), cache create 1h (burnt orange, deeper than `warn` amber so cost isn't confused with an error), cache write 30m (amber) and cache write 12h (burnt orange), uncached input (slate), output (violet). Unsplit / total-only cost (unlisted models, server tools, images, or legacy rows) uses neutral.
- **Quota windows** (`src/lib/colors.ts#getWindowColor`): `5h` sky, `7d` magenta, `7d_fable` lime, `1mo` violet; legacy Sonnet/Opus muted; `overage` neutral; unknown falls back to `--color-neutral`. Window colors appear only in chart strokes/fills/legends—never on `UsageMeter` bars or quota numerals.
- **Latency responsibility segments**: `--color-series-latency-{downstream,cclb,net,wait}` differ in lightness and hue (OKLab ΔE ≥ 0.13); internal stages step lightness via `STAGE_SHADE_OFFSETS`. `Live session` uses `--color-neutral`: it is open connection time, not latency.
- **Categorical chips** (`src/lib/colors.ts`, `src/lib/requestKind.ts`): session chips cycle 9 safe hues skipping warn/danger bands; request kinds use fixed safe hues (`main` stays quiet neutral `overlay-5`; `unknown` is outlined dashed neutral).
- **Usage & severity** (`src/lib/quotaSeverity.ts`):
  - `formatQuotaPercent`: whole percents everywhere (`<1%` for nonzero `<1`, `99%` for `99..<100`, `100%` only when exhausted, `—` for missing).
  - Severity is strictly **pace-relative** (`used − pace`): `warn` at `QUOTA_PACE_WARN_GAP` (10 pts), `danger` at `QUOTA_PACE_DANGER_GAP` (30 pts); zero absolute `used` thresholds. Untimed windows (Extra usage, credits, not-running) stay neutral.
  - **Credits**: whole truncated integer balance with `Coins` icon (never `%`, meter, or USD conversion). Absent credits (`has_credits: false`, not unlimited, not at limit, 0) are completely hidden across list captions, quota rows, Overview cells, and charts.
  - Rankings sort most-used first within attention priority groups; missing readings sort last. API-key upstreams span window columns with `No subscription quota`.

## 3. Typography & Readability

All type utilities are defined in `@theme` (`src/index.css`) using `rem` units; tabular lining figures (`tabular-nums`) apply globally to Hanken Grotesk numbers.

| Role | Size / LH / Wt | Usage |
|---|---|---|
| `text-display` | 32 / 36 / 300 | KPI figures, single headline metrics (only light weight) |
| `text-title-page` | 24 / 32 / 600 | `PageHeader` `h1` (when not duplicated by top bar), detail pane `h2` |
| `text-title-section` | 15 / 22 / 600 | `Section` `h2`, top bar title, modal/drawer/window titles |
| `text-title-card` | 14 / 20 / 600 | Card/confirm/empty titles, `md` meter `N% used` |
| `text-body` | 14 / 21 / 400 | Primary copy, table cells, dialog/notice copy |
| `text-body-sm` | 13 / 20 / 400 | Section/card subtitles, window captions, field-adjacent prose |
| `text-label` | 13 / 18 / 500 | Form labels, metric labels, `dl` keys, list names |
| `text-caption` | 12 / 16 / 400 | **12px UI floor** — hints, timestamps, reset/row captions, badges (`500`), tab bar labels |
| `text-overline` | 12 / 16 / 500 | **Only** sidebar and `⌘K` group headers (uppercase, 0.08em tracking) |
| `font-mono text-data` | 12 / 16 / 400 | **Only** copied/compared machine strings (IDs, hashes, models, paths, env vars, code) |
| `text-2xs` | 11 / 16 | **Only** sidebar footer version line (never in modals or tables) |

- **Strict bans**: no weights ≥700 (`font-bold`+); no `text-[11px]`; no `font-mono` for timestamps, durations, human names, badges, or prose; no uppercase strings with units/versions (`5h`, `v0.6.0`); no eyebrow/kicker text above headings; **sentence case** everywhere (`"Pool quota usage"`, `"Delete plugin"`).
- **Single `h1` rule**: every route renders one `h1` via `PageHeader` (`src/components/ui/primitives.tsx`); when its title matches the top bar (`ShellPageTitleProvider`), it stays `sr-only`.

## 4. Spacing, Surfaces & Responsive Rhythm

Spacing uses a 4px grid (`1..16` = `4..64px`). `src/components/ui/PageFrame.tsx` defines three frames. `bun run check:ui` and `e2e/ui-invariants.spec.ts` enforce:

- **Frames**: **FR1** Exactly one `DocumentFrame`, `ConsoleFrame`, or `SplitFrame` per route; no `className`/`style` overrides or external `h-shell` / `max-w-[90rem]` / `max-w-[120rem]` shells. **FR2** Declare the frame in YAML `frames:`. **FR3** Use `max-w-[90rem] mx-auto` and `16 / 32 / 40px` gutters (`SplitFrame` delegates to its panes). **FR4** Top insets: Document `20 / 32 / 40px`, Console `16 / 24px`, Split `0px`.
- **Headers**: **H1** One `<h1>` per route, owned by `PageFrame` or `EntityList`. **H2** A shell-matching `sr-only` `PageHeader` has no in-flow wrapper or layout height. **H3** Visible `DocumentFrame` headers, including `back`, leave `32px` to the body; no negative `-mb-*`.
- **Tabs**: **T1** One page-level `DocumentFrame.tabs` bar at most; first in flow when the header is hidden. **T2** One scrollable, non-wrapping row (`40 / 36px` plus `1px` rule). **T3** `32px` from bar to panel. **T4** Bar top and height agree within `±1px` across tabbed document routes at `390 / 768 / 1024 / 1440px`. **T5** Switching tabs moves nothing at or above the bar. **T6** In-content `Tabs` live inside cards/sections without a trailing link. **L1** `PageFrame` renders at most one cross-route `trailingLink` via router `<Link>`. **L2** `TAB_TRAILING_LINK_CLASS` matches bar height (`40 / 36px`, `13px / 500`, `nowrap`) without growing it.
- **Scroll**: **S1** `data-scroll-policy` (`page` | `panes-from-md` | `panes-from-lg` | `panes-always`) matches scrolling at each breakpoint, except fitted document's `min-h-[36rem]` safety floor. **S2** Pinned headers/footers (`shrink-0`) stay fixed on scroll and selection. **N1** `scrollWidth <= clientWidth + 1` at `390 / 768 / 1024 / 1440px`.
- **Dialogs & wizards (`D1`–`D6`)**: **D1** every modal/confirm renders via `Modal` or `ConfirmDialog` (`src/components/ui/primitives.tsx`; exempt: `CommandPalette.tsx`, `AppShell.tsx`, `Drawer`) using closed `size` (`sm` 400px | `md` 512px | `lg` 704px) and `layout` (`auto` | `wizard`) props without custom `max-w-*` or `min-h-[Nrem]` hacks; **D2** UI SDK `DialogViewport` flex-centers `DialogContent` within viewport bounds with zero horizontal overflow (never `top-1/2 -translate-y-1/2`); **D3** grid slots (`dialog-header`, `dialog-body`, `dialog-footer`, desktop `wizard-rail`) stay pinned while body/step panes scroll; **D4** multi-step flows use `layout="wizard"` (`size="lg"`), keeping popup/header/footer/primary-button rects within `±1px` across steps and resetting `scrollTop === 0`; **D5** transition `opacity` and `transform` only (`150ms`, never `height`/`max-height`/`width`/`top` or `interpolate-size`); **D6** accessible title, visible close control (`44px` `<md` / `32px` `md+`), locked `preventDismiss` during mutations.
- **Vertical rhythm**: optional top incident banner stack `space-y-3 empty:hidden` (12px between banners) → top `Usage` group `space-y-4 lg:space-y-5` (16/20px); major `Section` cadence `space-y-12 lg:space-y-16` (48/64px); `Section` title → content `gap-4` (16px). Standalone single-column settings cards cap measure at `max-w-3xl`.
- **Flat surface ladder**: `ground` (`bg-bg`) → flat `Section` (space-separated, no box) → `Card` (`.glass`: `bg-panel` + 1px `border` + `rounded-md`) → `Well` (`.well`: `overlay-3` fill, `rounded-sm`, zero border) → `Divider` (1px `border-row`) → `Overlay` (`.glass-strong`: `bg-sub` + 1px `border-strong` + `shadow-overlay`).
- **Surface bans**: never nest bordered boxes inside cards (use `.well` or dividers); never use backdrop blur, glows, or side-stripe left borders for selection/priority (use `bg-selected`, dot, icon, or badge); never keep empty `min-h-*` placeholder slots (`min-h-36`, `min-h-12`); `<pre>` inside `CodePanel` sits flush inside its parent border.
- **Radii**: `xs` (2px stacked bars/tags/skeletons), `sm` (4px controls/badges/wells/notices), `md` (6px cards/dialogs/overlays), `full` (dots/switches/theme pill only; `UsageMeter` tracks/fills are square).
- **Responsive structural adaptation (`390px`, `768px`, `1440px`)**: cards collapse to 1 column on phones; below `md` framed groups (Usage, Latest requests) unwrap into space-separated sections while list tables run edge-to-edge (`-mx-4`) between `border-row` dividers; request tables switch to 3-line cards below `43.25rem`; `h-shell` pins desktop console viewports cleanly. Check every change at `390px` and `1440px` with zero horizontal overflow.

## 5. Components & Interaction Anatomy

Shared primitives live in `src/components/ui/`: `primitives.tsx`, `Select.tsx`, `Tabs.tsx`, `Table.tsx`, `HelpIcon.tsx`, `UsageMeter.tsx`, `StackedBar.tsx`, `MetricCell.tsx`, `EntityList.tsx`, `DetailPane.tsx`, `charts.tsx`, `RequestEventsFeed.tsx`. UI SDK handles headless interactions; cc-lb owns all styling and tokens.

- **Header anatomy (`Section` & `DetailSection`)**:
  - Left: title + sibling `titleAddon` (`● Live`, `StatusBadge`, count, `<HelpIcon>`). **Never nest `<button>` / `<HelpIcon>` inside `<h2>`–`<h4>`**.
  - Right: `action` strictly for buttons/links (`SECTION_LINK_CLASS`). Align `items-center` on single-row headers, `items-start` only when a subtitle/description is present.
  - Collapsible `DetailSection` (`<details>`): plain-text `<summary>` with rotating 12px chevron; utility buttons sit outside `<summary>` in `headerAction`. Suppress empty body gaps.
  - **Top-level headers & secondary links**: top-level `DocumentFrame` and `ConsoleFrame` routes keep `PageHeader` visually hidden (`sr-only`, matching the top bar); only `EntityList` pane headers and sub-route `DocumentFrame.back` detail headers render visible `PageHeader` content. Never spend a standalone full-width row on a single secondary or cross-route link; attach `SECTION_LINK_CLASS` links to the owning `Section` `action` or card well/footer, and page-tab cross-route links via `DocumentFrame.tabs.trailingLink`.
- **`HelpIcon` & progressive disclosure**: 24px minimum clickable hit target (`h-4 w-4 max-md:h-6 max-md:w-7 after:-inset-1.5`), hover + focusable (`openOnFocus`). Use `tone="warn"` strictly for real risks/caveats, `tone="help"` for info. Merge help + warning on the same label/field into **one single `HelpIcon`** (never `?` + `⚠` side by side).
- **`Button` & `IconButton`**: one `primary` per view (`secondary` default; `ghost` tertiary; `danger` outline delete; `danger-solid` confirm dialog only). Disabled uses `control-disabled` (dashed border, `text-disabled`), never `disabled:opacity-*`; disabled `primary` adopts `secondary` styling; busy uses `aria-busy` + spinner. Pair same-size controls (`INPUT_SM_CLASS` 32px with `Button size="sm"` 32px). Every icon-only control uses `IconButton` with required `label` (44×44 `<md`, 32×32 `md`+).
- **`ToggleSwitch`**: `card` (well) or `compact` (`min-h-[44px] md:min-h-7` desktop 28px rows); `size="sm"` (`h-4 w-7`, caption muted) for nested options. Never raw `<input type="checkbox">` toggles outside `ToggleSwitch.tsx`.
- **`Select` vs `SegmentedControl` vs `Tabs`**:
  - Never raw `<select>`; always `<Select>` (`Select.tsx`).
  - `SegmentedControl` for **2–5 short inline choices** (40px `<md`, 22–26px `md`+; never top-level view modes).
  - **Mutually exclusive view modes / sub-views and 6+ horizontal choices MUST use horizontally scrollable `Tabs`** (e.g., Federation `Configuration` | `Automated setup`, Connect's 6 client tools). Pass bar-level secondary controls or a `SECTION_LINK_CLASS` cross-route link via `trailing` so the 1px bottom rule stays continuous outside `tablist`/`nav`; scroll fades use alpha masking so `Tabs` sits cleanly on either `panel` or page ground.
- **`Badge` & `StatusBadge`**: `Badge` is 20px sans (`neutral`, `ok`, `warn`, `danger`, outlined `accent`, `mono` for IDs only). `StatusBadge` is dot + `text-label` phrase (at most one per object header; green `traffic-success` for explicit `Live`/healthy, neutral muted `Off` when inactive).
- **Selection**: uniform `bg-selected` fill (`aria-current="true"` on list rows, `"page"` on nav), kept on hover; hover uses `bg-overlay-2` / `hover-bg`; focus uses `focus-visible:outline-2 outline-accent` (never `focus:ring`).
- **Tables & `RequestEventsTable`**:
  - Sticky `panel` header (36px sentence-case `text-faint`), `40px`/`32px` rows, zero-padding card wrapper with 16px outer cell inset. Never render `<SkeletonRow />` (`<tr>`) outside `<table><tbody>`.
  - Clickable table rows (`Audit`, `PluginCatalog`) use `tabIndex={0}`, `focus-visible` outline, Enter/Space activation guarded by `if (e.target !== e.currentTarget) return;`, and omit redundant trailing `>` chevrons or `Inspect` text buttons (keep icon actions in compact `w-12` cell).
  - `RequestEventsTable` columns: Timestamp, Principal, Upstream, Session, Kind, Model, Status, Latency, Tokens (`TokenCell` aligned `in → out   N% hit`), Cost (`MetricCell` + `StackedBar xs` + hover/Space breakdown popover). Always keep Session and Kind columns. Status shows the numeric HTTP code or outcome `IconButton`. Model trims leading `claude-` (11ch minimum + whole badges or drop).
- **`EntityList` & `DetailPane`** (`Upstreams`, `Principals`):
  - `h-shell` 360/400px list pane + scrolling detail pane (mobile splits list vs detail with back button; auto-selects row 1 on desktop).
  - Search/filter/sort toolbar mounts only from **8 items** (`ENTITY_LIST_TOOLBAR_MIN_ITEMS`); `q`/`filter`/`sort` sync to URL search params omitting defaults; non-match shows clear-filters empty state.
  - `DetailHeader` sticky `md`+ only, same control order (`Enabled` `ToggleSwitch` then `danger` Delete). `DetailSectionGrid` pairs equal-height sections from `@56rem`; wide/tall sections set `span="full"`.
- **Charts (`src/components/ui/charts.tsx`)**: spread `CHART_GRID` / `CHART_AXIS` / `CHART_CURSOR`; y-axis `0–100` (`N%`), no threshold lines; `SeriesFillGradient` on live windows (1× gradient if >3 windows isolated); OpenAI credits use a separate 96px small multiple below quota history, never dual-axis; `Sparkline` renders zero-baseline only with `showZero` (Traffic tiles keep 5 tiles, showing `—` for undefined cost/latency/error rate when empty). No donuts (use `StackedBar` + table); chart animations off.
- **Banners, Empty states, Dialogs & Pool safety**:
  - At most one `Notice variant="banner"` per page (real errors/conflicts/restart drift only; never healthy/routine confirmations). Empty states carry no frame or `0` fabrications (`—` instead).
  - Enabling/disabling an upstream or principal and deletion use `ConfirmDialog` (`danger-solid` when destructive, focus on Cancel, locked while pending). Reversible pool settings (router strategy, subscription preference, keepalive) apply immediately with `undoToast`.

## 6. Motion & Keyboard/Touch Accessibility

- Micro 150ms (hover/focus/dialog), Standard 200ms (drawer slide/backdrop), Attention 1–1.8s (live-row flash/shimmer). Animate only `color`, `opacity`, `transform` (rail width snaps, labels fade; charts/meters/live dots never animate).
- Honor `prefers-reduced-motion` without a global `0.01ms` kill.
- Keyboard/touch parity: `focus-visible` outline everywhere; `40–44px` minimum interactive heights `<md`; tooltips never hold interactive `<button>`s; no emoji/Unicode icons (use Lucide `strokeWidth={1.75}`).

## 7. Time Controls, Pricing Completeness & Bounded History

- **Time UX**: presets `All time`, `1h`, `6h`, `24h`, `7d`, `Custom` + timezone-aware (`useTimezone()`) `YYYY-MM-DD HH:mm` inputs and a date-only UI SDK calendar popover (`Modal` `<1024px`). Range/filter route transitions pass `resetScroll: false` and `keepPreviousData`. Embedded charts/drawers share `cclb.timeRange` (default `7d`); `/logs` owns URL range (default `All time`) and pauses live tail on fixed custom ranges.
- **List-price completeness**: unavailable pricing stays neutral (`text-faint`/`text-muted`), identical across viewports/themes. Forward-only rollup: positive unpriced remainder is `partial` (`+$`, caption `N unpriced` / `Partly priced`) only with ≥1 priced request or positive cost; otherwise `unknown` (`—`, `Price unknown`). Unmetered/zero stays `$0` only when fully classified (`No billable usage`). Plots leave gaps (`null`) on `unpriced`/`unknown` without bridging across priced points; indeterminate principals sort last and hold no share. Drawers decouple `Cost` from `Tokens` (rendering `Cost` whenever `cost_usd_micros != null` or `server_side_tool_usage` has entries), distinguish `No cost` vs `Provider-reported total` (`cost_source === 'provider_total'`) vs `Per-category cost not recorded` (`cost_source == null`), and display `server_side_tool_usage` counts concisely when present.
- **Bounded history (`useRequestEventsFeed` + `RequestEventsFeed`)**: tail status sits inline in `Section`/`DetailSection` `titleAddon` on Overview/detail panes and in the filter toolbar on `/logs`. `paged` (Logs) shows 50 rows/page with Prev/Next + `aria-live`; `infinite` (Overview/entity feeds) caps retained rows at 500 (revealing 50/scroll, live arrivals evicting oldest; SSE capped at 500 finalized/500 partial/500 tombstones). Both `paged` Next and `infinite` scroll-end trigger cursor fetches (no sentinel needed); Export exports all filtered retained rows.
- **Warm-up status tones**: `Healthy` green, `Idle` neutral, `Degraded` warn, `Down` danger across summary, counts, and filters.

## 8. Route Contracts

- **Global Shell & `⌘K`** (`src/components/layout/Sidebar.tsx`, `src/components/CommandPalette.tsx`): **10 links in 3 groups**: `Use` (`/connect` top) → `Monitor` (`/`, `/logs`, `/audit`) → `Configure` (`/upstreams`, `/principals`, `/plugins`, `/federation`, `/access`, `/settings`); never merge `Audit` into `Logs` or `Plugins` into `Settings`. Rail collapses 208px → 56px (`⌘B`). Mobile tab bar (`<lg`): `Overview`, `Upstreams`, `Principals`, `Logs`, `More`. `⌘K` derives routes from `useDesignNavigation('desktop')` + quick actions. Permission states: `PermissionState` on 403 (keep nav, no toast/retry); Disabled `Admin access disabled`; Keyless `Needs credential`.

- **`/` (`Overview`, `src/routes/index.tsx`, `src/overview/MultiProviderOverview.tsx`)**:
  - Both routes: skeleton until account discovery; default Overview on failure.
  - `sr-only` `PageHeader`, tight incident banner stack (`LiveTailFailureBanner`, `OAuthReconnectSummary`, `UpstreamApplyFailureSummary`), no header `Connect` CTA button.
  - Framed `Usage`: `1h 6h 24h 7d` controls **Pool quota usage** (max 2 columns at `md`+) and **Principal usage** (`View all principals`). `Upstreams` table only on `/upstreams` and `/providers/$provider`.
  - `ProviderPoolCard`: `22px` `ProviderLogo`, `20px / 28px / 600` provider name (`tracking-[-0.01em]`), trailing `ChevronRight`. Pool legends use `HelpIcon` on title for weighting + `TriangleAlert` `HelpIcon` on stale/retained legend rows; OpenAI credits appear as a legend row; xAI pool cards appear on `/` only when at least one `xai_oauth` upstream exists (omitting API-key-only pools), with pace severity on `xai_weekly` and untimed neutral `xai_monthly`; Gemini pools preserve group placeholders (`Not reported` when `eligible_upstreams === 0` or every account proves `absent`, else `No reading`, never inferring `5h` from `100%` weekly usage) and `/latest`-counted retained hints without altering pool math, while OpenAI/Gemini plots bound tail carry to `3,900s` and fall back to period-unknown meters when all canonical windows are absent.
  - Both: `Latest requests` (50/scroll, max 500), `titleAddon`: `FeedLiveStatus`, `action`: `Open logs`, no subtitle, `h-96 max-h-[60vh] min-h-48`.
  - Pool charts step at changes. Minute hover holds the preceding reading within valid coverage only.

- **`/providers/$provider` (`src/routes/providers.$provider.tsx`, `src/overview/ProviderOverviewPage.tsx`)**:
  - `sr-only` `PageHeader`, inline `<ProviderLogo>` before `Usage` heading, `Traffic` (5 KPI tiles, compact `TokensLegend`: `── Total`), `Top principals`, `Upstreams` (`UpstreamUsageTable`: up to 8 rows behind `Show all N` / `Show fewer`, integer-only OpenAI `Credits` cell without a sparkline, `Coupons` column when resettable sharing `deriveCouponNudge` expiry-risk highlighting across Anthropic and OpenAI — `warn` tone only when expiring within 24h or on/before the next natural reset — `Stale · <age> ago` / Gemini group placeholders, `Manage upstreams` link + count/`HelpIcon` in `titleAddon`), and `Latest requests`. On `/providers/xai`, `Pool quota usage` mounts only when an `xai_oauth` upstream exists, and `Latest requests` includes xAI `images` and `audio` events alongside Responses and Chat Completions.

- **`/upstreams` (`src/routes/upstreams.tsx`, `src/components/upstreams/`)**:
  - `EntityList` (always-visible S1 two-row toolbar matching `/principals`: row 1 full-width search alone; row 2 left `Filter` popover with orthogonal **Status** / **Auth** / **Provider** facets plus removable active-filter pill, and right-aligned explicit `Sort: Attention | Highest usage | Name` popover; default sort `Needs attention first`: terminal OAuth reconnect nudges → danger → warn → healthy → disabled) + `DetailPane`. Every `DetailSection` follows `[Title + Status/Help left / Action right]`.
  - List rows: two lines, right peak `%` (omitted for API keys) + provider-specific window facts (`ROW_WINDOWS_BY_PROVIDER`): Anthropic (`5h`, `7d`, `Fable`), OpenAI (`5h`, `7d`, plus whole `Coins` balance), xAI (`XAI_QUOTA_WINDOWS`: weekly `7d` and untimed monthly `1mo`), and Gemini (4 windows with `Stale`/group placeholders).
  - OAuth detail: notices → **Quota** + **Quota history** → **Recent requests** → **Credential** + **Account metadata** → **Linked API credits** (1-line, in-place picker) → **Warm-up**. Non-OAuth: notices → **API usage** (`CreditStrip`, contextual `Get reported usage`) → **WIF / Access / Credential** → **Linked subscription** → **Recent requests**. WIF (`Auth → WIF`, `Fingerprint` vs `/federation` `ShieldCheck`): `WifDetailSection` (no badge when healthy, `DetailFacts` + copyable IDs, `Re-check` verifies exchange only, `Edit WIF`, revert CTA). Connect: single-screen **With AI agent** (`Copy prompt` primary pre-paste, `org:admin` warning, `onPaste` collapse, `Apply JSON`/`Cancel`, credit grant) + single-screen **Manual** (`showAnthropicQuickFill`). `hideRail` on switch/`directWifStart`; `Edit WIF` `layout="auto"`; 1-step Vertex revert. `KindStep` shows `Not configured` at 0 identities (links `/settings#workload-identities`). Verify-on-submit (`409` inline, `400` stages, `422` keeps `Re-verify & save` + `Save unverified` inside `<Notice>`).
  - Anthropic WIF: SA **Reported** else **Estimated**; missing `org:admin` shows `Finish report setup` + `UsageReportLinkGuide` (only `Check now` re-checks; passive polling reads report status). OpenAI reporting uses one `<Drawer>`.
  - WIF billing: show active reason, observation, remedy, last probe, and next check or suspension reason; failed refreshes show last-known state without schedule; legacy rejections are neutral history.
  - Links (`upstream_links_v1`): flat `DetailRows`/`.well`, `undoToast` on `Unlink`, `+N` header, `initialCredentialMode: 'api_key'`. Credit grant `.well` sub-block under `This month (UTC)`: square `CreditMeterBar`, `$X.XX est. remaining`, confirmed `Remove budget`. Settings `#workload-identities` 5-col table (clickable `Upstreams`, `Retry`, example TOML w/ `allow_k8s_token_request`); `ConfigEditor` marks `upstream_wif` `Deployment-owned`.
  - Vertex project/location/`Fallback locations` edit apart from credential. The fallback hint must say cc-lb may process requests there; it is disabled under a custom base URL, and detail shows the ordered list only when set; endpoint edits need `upstream_credentials:update` in enforce.
  - OpenAI coupons: future-expiry valid Codex credit (`—` if stale); `warn` within 24h or before next reset; keep dialog open on reject, hold uncertain claims pending.

- **`/principals` (`src/routes/principals.tsx`, `src/components/principals/`)**:
  - `EntityList`: `320px` rail at `md`+; always-visible toolbar with full-width search alone above left `Filter` (independent **Status** / **Kind** / **Policy** facets, one removable active pill) and right `Sort: Name | Most active` popover. Rows show `Disabled` dot and non-default `Keepalive` / `Restricted` / `Compat`, no `rev N`.
  - Detail order (500-row `Recent requests` replaced by `/logs?principal_id=`):
    1. **Usage** (`PrincipalsActivity`): flat, metric-first 4-column grid, shared `28px` provider baselines. **Requests**: inline zero-based share bar; **Input / output**: shared `/` position, both values right-aligned; **Errors**: aligned count/rate, quiet `0` without `0.0%`; **Est. catalog cost**: whole dollars (`$184`, `<$1`, `$0`), exact micros on hover, `—`/`+$` completeness. `Open in Logs ↗` immediately left of rightmost `1h 6h 24h 7d` `SegmentedControl` (shared `cclb.timeRange`).
    2. **Proxy keys**: `Setup in Connect ↗`; omit `Status` when all keys active and enabled. One-time reveal: 1-line `umask 077`/`chmod 600` save to `~/.config/cc-lb/proxy-key`, then `Continue in Connect ↗`. On `/admin/v1/status` `proxy_keys.disabled = true`: header `Disabled by config` + `<HelpIcon tone="warn">`, disable `Issue key` with `<Hint>`, warning `Notice`, unrevoked rows `Blocked` with hover/focus popover; retain list/revoke.
    3. **Access**: when all default, quiet `.well` (`Unrestricted · Any model · All enabled upstreams · No limits`) with `Models` / `Upstreams` / `Limits` triggers. Inline editors (structured `LimitsEditor` and `Allowed upstreams` included) open on demand or when non-default.
    4. **Policy & overrides**: `Default chains ↗` → `/plugins?tab=defaults`, 1-line `Routing & shape`; `Edit policy` or `#principal-router` opens `Drawer` (`RouterSlotEditor` + `ShapeSlotEditor`). Conditional `OpenAI OAuth compat`: `Server defaults` / `N overrides`; `Override`/`Edit overrides` opens `OpenaiOauthCompatDrawer` (19-field search, `Overrides only`).
       - **Router → Basic**: show the switch if a quota or Gemini upstream is in scope and allowed. Across all allowed upstreams, any quota upstream means `Prefer subscription upstreams`; otherwise use `Prefer Gemini cache reuse`. Same principal-wide chain with Undo. Help explains affected providers, prefix reuse, terminal selection when off, and explicit cache ownership. Custom chains stay Advanced-only.
    5. **Cache keepalive**: conditional; inactive `Off` badge + muted triggers; prose in `HelpIcon`. Sessions drawer: split pane at `md`+, phone `Back to sessions`, **Net/Saved/Spent**, lifecycle badges `Warm`/`In use`/`Returned`/`At limit`/`Expired`/`Failed`/`Not tracked`. Timeline pulse details on hover/pin without repeating table. `Paused`/`Expired` never fabricate renewals or extend follow-up past renewal TTL.
    6. **Federation**: `Manage in Federation ↗`, `N rules · M identities`, warning `N disabled rules` only if nonzero. `Targeting rules` `<details>` opens if a rule/issuer is disabled or `proxy_keys_disabled`; `jit_human` linked identities use `Unlink` `ConfirmDialog`; query errors have `Retry`.
  - Create modal selects the new principal; `Default limits (optional)` collapsed; active `New principal plugins` summary links `Edit defaults` to `/plugins?tab=defaults`.

- **`/connect` (`src/routes/connect.tsx`, `src/components/connect/connectGenerators.ts`)**:
  - Single-column setup hub: 2-option `SegmentedControl` (**Federation** | **Static proxy key**, auto-defaulting to `Federation` when `proxy_keys_disabled` is true OR ≥1 enabled issuer AND ≥1 enabled rule exist, else `Static proxy key`; blocked warning Notice with `/federation` link if Federation selected without both, and warning Notice with Federation/Settings actions if Static selected while `proxy_keys_disabled`). **No `Acting as`, no `Verify connection`, no capabilities/rotation cards.**
  - Inline `.well` `Proxy origin` (`Change` → `INPUT_SM_CLASS` `<input type="url">` with Enter/Escape + `Reset` when overridden), defaulting via `src/lib/proxyOrigin.ts` (server `listener.public_proxy_url` from `/admin/v1/status` → `window.location.origin`).
  - Mode-aware URL validation: Static accepts `http://<LAN-IP>:<port>` (`validateStaticProxyOrigin`); Federation enforces HTTPS, allowing `http://` only for loopback hosts or Kubernetes Service names (`<service>.<namespace>.svc[.cluster.local]`), the same boundary `cc-lb-auth` applies with `allow_insecure_http = true`.
  - Federation selectors show **only `enabled` issuers and `enabled` rules** (resetting selection if disabled), omit `All`/`Any enabled issuer` so a concrete issuer is always chosen, and auto-select `proxy_header` (Zero-CLI placeholder key mode) when configured. `Auto-match on exchange` omits `federation_rule_id` by default; for automatic exchange and `proxy_header`, the server picks the single most specific matching rule and denies access if it cannot pick one.
  - 6 client `Tabs` (`Claude Code`, `Codex CLI`, `Gemini CLI`, `oh-my-pi`, `OpenCode`, `SDK / curl`) × 2 output formats in `SegmentedControl` (`Agent prompt` default | `Manual snippets`). All outputs include exact provider prefixes (`/anthropic`, `/openai/v1`, `/openai/backend-api/codex`, `/gemini`, `/xai/v1`), Nix-aligned client configs, 0-token verification (asserting `HTTP 200` + `application/json` so 302 Access redirects and HTML fallbacks fail), and either non-destructive atomic `~/.config/cc-lb-auth/config.toml` setup (`oidc`/`cloudflare_access`/`workload_file`) or Zero-CLI placeholder `"warp"` setup (`proxy_header`). Static key hint warns when 0 principals exist and points to `~/.config/cc-lb/proxy-key`. Bottom **Provider endpoints** table (`overflow-x-auto`) with `<HelpIcon>` (xAI row advertises `/xai/v1`: Responses HTTP + WS `/xai/v1/responses`, Chat Completions, Images, Audio/TTS, Videos).

- **`/federation` (`src/routes/federation.tsx`, `src/components/federation/`)**:
  - **Admin-only**, split into top-level `Tabs` (`Configuration` | `Automated setup`, `?tab=setup`) with `User onboarding in Connect ↗` (`Connect ↗` on phones) in `trailing`. **Configuration** (`lg:h-shell lg:overflow-hidden`, `max-w-[90rem] mx-auto`): `276px` left rail pins `OIDC issuers` at top, scrolls issuers independently (`lg:overflow-y-auto lg:overscroll-contain`), and pins `Signing keys` (+ `Unmatched identities` if any) at bottom with `active` count and truncated KID/alg; right pane scrolls independently and resets scroll on pane switch (`Automated setup` and `< lg` use document flow). Issuer detail shows header (truncated UUID/Issuer chips, `Edit`/`Delete`), `.well` metadata (`Allowed audiences` chips, `header:` / `fallback sub:` badges), scoped 5-col `Mapping rules` (`explicit_principal` links to `/principals?selectedId=...`, `JIT human` omits default `email`, copyable `key | value` chips, `fallback sub`, compact `TTL`, `IconButton` actions), and normalized-authority `External identities` (`HelpIcon` on `jit_human`). `Signing keys` view shows copyable KID and `Rotate`/`Mint signing key`/`Retire`. Dual empty CTAs (`Set up with AI agent` / `Add issuer manually`), no `rev N` rows, no duplicate `EmptyState` buttons. **Automated setup** (`FederationSetupPanel`): `Agent prompt`/`Manual commands` control, `lg:grid-cols-4` core fields + collapsible `md:grid-cols-2` 5-field `Optional overrides` (`Proxy header`, `Fallback subject claim`), `primary` `Copy prompt`, bottom `Live state` + `Open Configuration →`.
  - Mapping rule forms use discrete entries for `groups_any` and `audiences_any` (labeled `groups any` and `audiences any`). Audience help explains the issuer allowlist, and the rule summary shows configured audiences without repeating the unrestricted default.

- **`/logs` (`src/routes/logs.tsx`)**:
  - Hidden `PageHeader`; 32px toolbar, debounced model search, removable chips. `Errors only` suppresses its duplicate chip. `Kind` defaults to generation; `event_kind=all` sends `source_kind=all`.
  - Bounded search: show `Searched back to <time>`, or `No matches since <time>` when empty, with `Search older`. Continue only on click.
  - Rows show the original request kind. Session shows the logical ID, then raw thread, then API session. Color logical sessions by principal, harness, and logical ID. The Session filter matches the exact raw thread via `?session=`.
  - Harness filters history, histogram, and live tail. Show the local mark before each harness name in the selector and drawer. Keep version, role, observed kind, evidence sources, and copyable IDs in the drawer.

- **`/audit` (`src/routes/audit.tsx`)**:
  - `sr-only` `PageHeader title="Audit"`, 1-row 32px toolbar with `Custom range` toggle expanding `From`/`To` on row 2, `RelativeTime compact` + `Hint`, no 7th chevron column, keyboard-accessible rows opening `AuditEntryDrawer`. Container-responsive column narrowing and edge-to-edge phone cards.
  - Filter history by type (Writes by default), principal and time. Scroll or use `Load older entries`. Keep rows visible during loading and retry. Filter changes and `Refresh` restart at the newest match.

- **`/plugins` (`src/routes/plugins.tsx`, `src/components/plugins/`)**:
  - Top-level `Tabs` (`Library` | `Default chains`, `?tab=defaults`) with `<Badge tone="neutral">` counts and `Principals` link in `trailing`. `Library` uses a single `Upload plugin` modal trigger (`size="md"`, header leading on phones; no desktop inline dropzone box), clickable keyboard-accessible rows without `Inspect` button, and compact `w-12` `Actions` cell. `Default chains` renders a 2-column `.glass` card layout (`Router` ordered filter steps + header `Add filter` popover, `Shape` single-select radio list) copied onto newly created principals (manual and Federation JIT). Detail page puts `Use this plugin` (including `Configure new principal defaults`) in sticky right sidebar, resolves `default_principal_plugin_chain` entries in `Used by`, moves slot descriptions into focusable `<HelpIcon>` / `<Hint>`, and omits empty `Manage` section on Built-in plugins.

- **`/access` (`src/routes/access.tsx`)**:
  - `DocumentFrame` with compact policy strip (mode badge, confirmed next step Off → Shadow → Enforce, break-glass downgrade warning; default role None or any live role with categorized risk confirm) and `People` / `Roles` tabs.
  - `People`: full-width `Table` (search + role filter), assigned role chips with `×` remove, `+ Role` multi-check popover (atomic built-in swap), and confirmed status toggle. `Roles`: expandable permission breakdown + `View as` down-scoped role preview (warn banner below topbar with `Exit role view`). Refetch stale writes with guidance, never replay.

- **`/settings` (`src/routes/settings.tsx`, `src/components/settings-config/ConfigEditor.tsx`)**:
  - `sr-only` `PageHeader`, no Version card. Ordered sections: **Configuration** (single top status strip inside card + right-aligned `CategoryStatusSummary` preventing layout jump; zero routine/valid banners; pristine operational-risk fields use a single merged `<HelpIcon tone="warn">` and show inline banners only when edited; 390px dirty toolbar wraps `Save to config file` full-width on row 2) → **Workload identities** (deployment `[[upstream_wif.identities]]` table, restrictions, bound count, `Add upstream`) → collapsible **Config history** (`Button ghost` + `aria-expanded`, auto-expands on error) → **Localization** (`max-w-3xl`, defensive `try/catch` around locale enumeration) → **Data & backups** (`max-w-3xl`).
