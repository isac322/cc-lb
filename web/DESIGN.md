---
name: cc-lb Admin Web
description: Instrument cluster for an Anthropic-compatible quota pool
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

## 1. Identity

cc-lb admin is an instrument cluster for a quota pool. The question it answers first is how quota usage is moving: per window, how much is used, what is closest to the limit, and when it resets. Everything else (traffic, upstreams, principals, logs) is a drill-down from that reading.

- Usage is the instrument. Every quota figure is written as what is **used** (`N% used`), the same utilization Claude reports, so it compares with Claude's own screens without conversion. Usage over time comes before any single current value.
- Readability comes before atmosphere. When a choice trades legibility for character, legibility wins.
- The ground is a neutral graphite at night and a pale graphite by day. Surfaces sit one flat step above it, drawn with 1px lines. No blur, no glow, no decorative gradient.
- One accent, near-monochrome: a silver with a faint blue whisper at night, a deep ink by day, used at instrument scale only. Hue lives in the data; explicit healthy/success status is green, warn and danger are the severity hues, and healthy-by-default states may remain omitted.
- Hanken Grotesk is the voice of the product, including every number. Geist Mono is only for strings an operator copies or compares character by character.
- Show exceptions; omit repeated healthy-by-default labels, while explicit success and live states use their semantic tones.

### Brand

The brand mark is the let-gate: two squared bracket "c" shapes facing each other so they form a gate, with one lane passing straight through it. It replaces the old open dial and is drawn by `BrandMark` (`components/layout/Sidebar.tsx`) in the rail, the top bar and the sign-in frame. The repository brand kit lives in `assets/brand/` (master marks, favicon set, app icons, lockups, README hero, social preview) with geometry and palette in `assets/brand/tools/brand.py`; the usage rules are in `assets/brand/README.md`.

- The brackets draw in `text` ink; only the lane draws in `accent` — it is the one place the accent appears as part of identity.
- Flat graphite always: no gradients, glows, shadows or decorative noise, in any asset.
- Below 24px the mark uses the 16-grid snapped variant (`mark/cc-lb-mark-16-*.svg`), which is what the favicon ships; 16px is the minimum rendered size.

## 2. Colors

### Palette

Graphite is the one scheme: a near-achromatic graphite ground, a near-monochrome accent (silver with a faint blue whisper at night, deep ink by day), with hue carried only by the data — severity, series and categorical chips. Night is the default (`:root`, `[data-theme="dark"]`). Day applies with `[data-theme="light"]`, or with `[data-theme="system"]` when the OS prefers light. Both are defined in `@layer base` in `index.css` and registered through `@theme inline reference`.

| Role | Token | Night | Day | Usage |
|------|-------|-------|-----|-------|
| Ground | `--color-bg` | `#161719` | `#e3e5e7` | Page, rail, top bar, tab bar, "More" sheet |
| Raised surface | `--color-bg-sub` | `#232527` | `#f7f8f9` | Dialogs, drawers, popovers, menus, select popups, tooltips |
| Panel | `--color-panel` | `#1c1e20` | `#eeeff1` | Card fill (`.glass`), sticky table header, nav hover |
| Panel strong | `--color-panel-strong` | `#232527` | `#f7f8f9` | Selected segment, secondary button and theme pill hover, pressed toolbar toggle |
| Input | `--color-input-bg` | `#161719` | `#f7f8f9` | Inputs and select triggers |
| Toast | `--color-toast-bg` | `#232527` | `#f7f8f9` | Sonner toasts |
| Line | `--color-border` (`border-subtle`) | `#2f3033` | `#cacccf` | Card edges, card header rule, top bar and rail edges, chart gridlines |
| Line strong | `--color-border-strong` (`border-subtle-strong`) | `#6a6c6f` | `#7e8084` | Inputs, secondary buttons, overlays, chart cursor |
| Row line | `--color-border-row` (`border-row`) | `#26282a` | `#d7d9dc` | Table and list row dividers, dividers between peers |
| Meter track | `--color-progress-track` | `#2c2d2f` | `#d1d3d5` | Usage meter and stacked-bar tracks, switch off |
| Overlay steps | `--color-overlay-{1..6}` | 2–8% white | 2–8% ink (`#18191c`) | Wells (`overlay-3`), neutral badges (`overlay-5`), list-row and nav hover (`overlay-2`) |
| Hover | `--color-hover-bg` | 4% white | 4% ink | Interactive table row hover |
| Selected | `--color-selected` (`bg-selected`) | 8% white | `#18191c` at 7% | Selected list and table rows, active nav item and tab bar item, command-palette selection |
| Text | `--color-text` | `#edeeee` | `#18191c` | Primary text, healthy quota figures |
| Text muted | `--color-text-muted` | `#c0c1c3` | `#484a4e` | Secondary text, labels, used %, notice bodies |
| Text faint | `--color-text-faint` | `#9d9ea0` | `#595b5e` | Captions, table headers, chart ticks, placeholders |
| Text disabled | `--color-text-disabled` | `#626365` | `#8a8c90` | Disabled control labels and icons (`control-disabled`) |
| Border disabled | `--color-border-disabled` | `#4a4c4e` | `#afb1b4` | The dashed line of a disabled bordered control |
| Accent (silver / ink) | `--color-accent` | `#ccddee` | `#1f2c3d` | See "Accent" below |
| Accent hover | `--color-accent-hover` | `#dceaf8` | `#142030` | Fill and line of a hovered `primary` button |
| Accent dim | `--color-accent-dim` | `#ccddee` at 14% | `#1f2c3d` at 10% | Text selection, live-row flash, calendar day selection, time-strip wash |
| Accent text | `--color-accent-text` | `#779cc2` | `#0a345a` | Links, accent badge text, select check marks |
| Accent ink | `--color-accent-ink` | `#181a1c` | `#ffffff` | Text and the switch knob on a solid accent fill |
| Healthy status | `--color-traffic-success` / `--color-traffic-success-text` | green | green | Displayed success and healthy dots/text; `--color-ok` remains graphite for metric fills such as healthy quota and pace bars |
| Warning | `--color-warn` / `--color-warn-text` | `#f0b429` / `#f0b429` | `#8a5a00` / `#7a4f00` | Fills, dots, lines / text |
| Danger | `--color-danger` / `--color-danger-text` | `#ff6f61` / `#ff8a7e` | `#a61e30` / `#a61e30` | Fills, dots, lines / text |
| Danger solid | `--color-danger-solid` / `-hover` | `#c7372c` / `#b02f25` | `#a61e30` / `#8e1828` | White-text fill of `danger-solid` buttons |
| Neutral | `--color-neutral` | `#939495` | `#6d6f72` | Pending, skipped, disabled, connecting and unknown dots when no explicit success/live tone applies |
| Backdrops | `--color-modal-backdrop` / `--color-drawer-backdrop` | `#060708` at 72% / 60% | ink at 40% / 32% | Behind dialogs and drawers |
| Overlay shadow | `--color-overlay-shadow` | black at 50% | ink at 16% | The one elevation shadow |
| Scrollbar | `--color-scrollbar` / `-hover` | `#2f3033` / `#6a6c6f` | `#cacccf` / `#7e8084` | WebKit scrollbar thumb |
| Window series | `--color-series-{5h,7d,1mo,fable,sonnet,opus,overage}` | `#63b1f9` / `#cd5cac` / `#a896eb` / `#bbe75f` / `#629092` / `#91745d` / `#a3a5a8` | `#0c82bf` / `#8d1071` / `#54349c` / `#486a00` / `#39555c` / `#6a5647` / `#616366` | Quota window series in charts, legends and window swatches |
| Token series | `--color-series-{cache-read,cache-create-5m,cache-create-1h,input,output}` | `#24c27d` / `#e48d28` / `#cc612e` / `#96a6bb` / `#997fde` | `#278a47` / `#cc8d16` / `#bf5b0d` / `#657689` / `#613ea6` | Token and cost slices, the Tokens KPI's cache-miss line |
| Latency series | `--color-series-latency-{downstream,cclb,net,wait}` | `#c56f9b` / `#5d98f4` / `#6f9436` / `#6dd9d6` | `#6b2f57` / `#234f99` / `#547d2b` / `#279592` | Latency responsibility segments (`bg-series-latency-*`) |
| Chart fill | `--chart-fill-opacity` | `0.12` | `0.10` | Sparkline area fill; quota gradients start at 2× this |

Contrast (WCAG) holds on every surface in both themes: text at least 13:1, muted at least 6.9:1, faint at least 5.4:1; accent, warn and danger text at least 4.5:1 on the ground, on surfaces, on their own `/12` badge fill and on the selected-row fill; white on `danger-solid` at least 5.2:1. `border-strong` stays at least 3:1 against the ground as a non-text boundary. `text-disabled` is deliberately lower — about 2.9:1 — legible but a clear step below `text-faint`, so an unavailable control reads as such at a glance.

**Token composition** (`components/ui/usage/sliceColors.ts#USAGE_CATEGORIES`) is the one category → color list for every token and cost bar, popover and breakdown: request-table cells, the request drawer, and the Overview principal cost popovers. Cache read is green, the good outcome (the prompt came from cache); cache create is amber (5m) and burnt orange (1h), the costly miss — conspicuous but never red, because it is not an error; both sit deeper than the `warn` amber so a cache write never reads as a warning. Uncached input is a quiet slate; output is violet. Segments always draw in that fixed order: cache read, cache create 5m, cache create 1h, input, output. Cache read leads so the green run from the left edge reads directly as the hit, and both cache outcomes sit side by side. A mostly green bar is a high cache hit; amber or orange is cache writes. Cost bars use the same categories, colors and order (`costCategories.ts`); cost no category accounts for is a neutral `Unattributed` slice.

**Quota windows** (`lib/colors.ts#getWindowColor`, returned as `var()` references so charts follow the theme): 5h is sky, 7d is magenta, 7d (Fable) is lime, and 1mo is violet. The legacy 7d (Sonnet) and 7d (Opus) windows are muted teal-gray and brown-gray; `overage` (Extra usage) is a neutral gray, and unknown keys fall back to `--color-neutral`. The 5h, 7d and Fable colors target OKLab ΔE ≥ 0.12 pairwise under protan, deutan and tritan simulation and stay clear of the warn and danger tokens. `ApiUsageCard` reuses these tokens for model families (Opus → opus, Sonnet → sonnet, Haiku → 5h, Fable → fable). The backend's `unified` account-restriction envelope is requested alongside `overage` for OpenAI subscription credits. They produce one balance per upstream and neither is plotted as a percentage. Routing restrictions remain independent of the displayed balance.

xAI's weekly window uses the same `7d` swatch, legend, and shared Overview column as OpenAI. Its monthly window is labeled `1mo` and uses a separate violet series. xAI has no 5h meter.

**Latency** responsibility segments (Downstream, cc-lb, Upstream net, Upstream wait; renewals use cc-lb) have their own `--color-series-latency-*` tokens, used only by latency bars and breakdowns: downstream magenta, cc-lb blue, upstream net lime, upstream wait teal. The four differ in lightness as well as hue, so any two stay at least OKLab ΔE 0.13 apart, and 0.1 under protan, deutan and tritan simulation. In the drawer's request timeline, internal stages take the cc-lb hue and upstream stages the upstream-wait hue; stages within one group step through a fixed lightness × hue offset table (`STAGE_SHADE_OFFSETS`) so chronological neighbours stay at least ΔE 0.13 apart.

**Categorical chips** use `categoricalColor(hue)` (`lib/colors.ts`): text at OKLCH L 0.42 by day / 0.83 at night (≥ 4.5:1 on the chip's own tint over every table surface, including the selected row), a series-strength dot, and a 14% / 18% tint. The accent is near-achromatic, so chips can use most of the wheel: session chips draw from a fixed palette of nine hues (`SESSION_HUES`: 110, 135, 200, 230, 255, 280, 305, 330, 355; ≥ 21° apart) that skips only the warm band ~5–100 (danger, warn and the cache-write series, and the khaki tint they create next to warn), with 355 as the pink end nearest danger. A session keeps the slot it was first given: a new session takes its hashed slot (FNV-1a), or the least-used slot along the probe order when that one is taken — the first nine sessions seen never share a hue, and past that each hue carries an even share. Assignment is per page session, so a session's chip is stable for a sitting but may change on reload. Request kinds (`lib/requestKind.ts`) have fixed hues ≥ 20° apart, every badge color at least OKLab ΔE 0.08 from warn, danger and the cache-write series in both themes — side 108, session title 128, prewarm 148, memory 168, notification 196, subagent 216, look at 236, compaction 256, review 276, auto thinking 296, guardian 316, advisor 336, recap 356; custom kinds hash into the same safe arcs (108–170 and 195–358). `main`, the bulk of traffic, is the quiet neutral badge (`overlay-5`, muted text) and `unknown` an outlined dashed neutral badge.

### Accent

The accent is near-monochrome — a silver with a faint blue whisper at night, a deep ink by day — so it marks the instrument by fill and position, not by hue: the solid fills (the `primary` button, the switch "on" track) and the focus ring. It appears only as:

- the brand mark,
- the one `primary` button per view,
- focus rings, the switch "on" track, tab underlines, accent badges and links (as `accent-text`). Displayed connection and feed `Live` indicators use the semantic `ok` green instead of the accent.

Selection stays neutral (`--color-selected`), never an accent tint. The accent is never a KPI color, a sparkline color, a chart series, a page decoration or a card fill. The KPI series and sparklines are `text-muted`; the Tokens KPI's second series is the cache-create amber, and the error-rate sparkline turns `danger` only with errors.

### Rules

- Status colors mark state only: dots, badges, severity, incident notices, destructive actions. Explicit healthy or successful status uses the green traffic-success tokens; `warn` is amber and `danger` is red. Quota and pace metrics remain graphite when healthy or on pace, and categorical, disabled, revoked and unknown states remain neutral.
- Status-colored text always uses the `*-text` tokens. Never use raw Tailwind palette classes (`text-red-400`, `zinc-*`) or hex literals in components.
- Amber, orange and red mean severity. The one deliberate exception is cache create in the token series (amber 5m, orange 1h): a cache write is the costly outcome, so it should stand out, but it is never red. Quota window series, session chips and request-kind badges stay clear of warn and danger.
- Window identity colors appear only in chart series and legends, never on a meter or a quota numeral.
- No glows or brand-color surfaces. The only gradient is data: the vertical fill under a quota chart's live windows (`SeriesFillGradient`).
- Tokens are registered through `@theme inline reference`, so every utility (`text-text`, `bg-overlay-3`, `border-subtle`, `bg-series-5h`) supports `hover:`, `focus-visible:`, `dark:` and `/opacity` variants. `dark:` follows the app theme (`data-theme`), not only the OS.
- For data colors computed in JS and used as text, use CSS `light-dark(<light>, <dark>)`.

### Usage and severity

`lib/quotaSeverity.ts` is the only source of quota wording and color.

- The primary figure is what is used, written `N% used`: `formatQuotaPercent` gives the number and the layout adds "used" (as a muted word, or `sr-only` where a compact row shows only `N%`). `left` and `headroom` are never used for quota, and charts never invert usage.
- Rounding never lies (`formatQuotaPercent`): whole percent everywhere, lists, cards and chart tooltips alike. A non-zero reading below 1% is `<1%`, never `0%`; a reading from 99% up to 100% is `99%`, so `100%` means exhausted. No reading (null or non-finite) is `—`.
- Severity (`quotaSeverity`) is pace-relative: usage far ahead of even pace reads worse than the same figure on pace. The warn/danger marks are the gap `used − pace` alone: `danger` at a 30-point gap (`QUOTA_PACE_DANGER_GAP`), `warn` at 10 (`QUOTA_PACE_WARN_GAP`), `ok` below. There are no absolute `used` thresholds. A window without a pace reading — untimed windows such as Extra usage, or a window not running — stays neutral at any figure, and a missing `used` reading is `none`, not `ok`.
- **Credits** are a balance, not a utilization window. Show the current balance truncated to a whole number, without a meter, percentage, or USD conversion. Numeric readings need no status badge or source caption. When there is no current number, show the reported exceptional state or a dash for no reading. An account that reports no credits (fresh `has_credits: false`, not unlimited, not at its limit, and no balance other than zero, as for Team members and Free or Pro accounts without purchased credits) shows no Credits field at all: no list caption, Quota row, Overview cell or history chart, and it does not count toward the pool's credit coverage.
- Numerals: healthy is `text-text`; warn and danger use `QUOTA_SEVERITY_TEXT_CLASS` (`text-warn-text`, `text-danger-text`); no reading is `text-text-faint`. Compact per-window facts in a list caption stay `text-muted` while healthy.
- Meter fills follow the same severity: `text-muted` ink while healthy, the `warn` and `danger` fills past those marks. Never the accent, never a window color.
- Rankings order by the most-used window, highest first; a row without a reading sorts last in its group.
- API-key upstreams have no subscription quota. The Overview usage table spans the window columns with `No subscription quota` (`text-body-sm` muted); the upstream list shows no figure and no window facts, only `API key` as the caption.

## 3. Typography

### Type roles

Each role is one Tailwind utility (`@theme` in `index.css`) that sets size, line height, weight and tracking together. All sizes are `rem`, so the browser font-size preference scales them. The body default is 14px / 1.5 sans with tabular lining numerals.

| Utility | Size / line height | Weight | Tracking | Use |
|---------|--------------------|--------|----------|-----|
| `text-display` | 32 / 36 | 300 | -0.02em | KPI values and single headline figures in detail panes |
| `text-title-page` | 24 / 32 | 600 | -0.01em | `PageHeader` h1 when it is not already the top bar's page name; entity titles on detail panes. Sans, never mono |
| `text-title-section` | 15 / 22 | 600 | 0 | `Section` h2, top bar page name, quota window names on upstream detail, Modal and Drawer titles |
| `text-title-card` | 14 / 20 | 600 | 0 | Confirm-dialog title, empty-state title, `N% used` on a `md` meter |
| `text-body` | 14 / 21 | 400 | 0 | Primary copy, table cells, dialog descriptions, notices |
| `text-body-sm` | 13 / 20 | 400 | 0 | Section and card subtitles, window captions, field-adjacent copy |
| `text-label` | 13 / 18 | 500 | 0 | Form labels, metric labels, `dl` keys, identity name. Sentence case |
| `text-caption` | 12 / 16 | 400 | 0 | Hints, timestamps, reset captions, list-row captions, badges (at 500), tab bar labels |
| `text-overline` | 12 / 16, uppercase | 500 | 0.08em | **Only** rail and command-palette group headings |
| `font-mono text-data` | 12 / 16 | 400 | 0 | IDs, hashes, key IDs, model IDs, error codes, paths, env vars, request IDs, code |
| `text-2xs` | 11 / 16 | — | — | **Only** the sidebar footer (version line) |

Table headers use the `table-header` utility: 12 / 16, 500, `text-faint`, sentence case.

### Font stack

- Sans: `Hanken Grotesk Variable`, `Hanken Grotesk`, `ui-sans-serif`, `system-ui`, `-apple-system`, `Segoe UI`, `sans-serif`.
- Mono: `Geist Mono Variable`, `Geist Mono`, `ui-monospace`, `JetBrains Mono`, `monospace`.

### Readability rules

- 12px is the floor. The one exception is the 11px sidebar footer; chart ticks, badges, captions and tab bar labels are all 12px or larger.
- Weights are 300, 400, 500 and 600. 300 is for display numerals only; 600 for titles; 500 for labels, buttons and emphasized numbers. No 700 (the base layer resets the UA `th` bold).
- Numbers (%, $, ms, counts, durations) are sans with tabular figures everywhere. Units sit in `text-muted`, at the same size in running text ("669 ms") and one step smaller only beside an emphasized figure (`87%` + `used`).
- Mono only for machine strings an operator copies or compares character by character. Never for times, dates, durations, names people chose, prose, labels or badges.
- Uppercase only through `text-overline`. Never uppercase a string that contains a unit, version or identifier (5h, 7d, 5m, v0.6.0).
- Sentence case for every heading, button, tab and label ("Recent requests", "Delete plugin", "Pool quota usage"). Use plain words ("Admin address", not "Admin Addr").
- No eyebrow or kicker text above a heading.
- Every route renders exactly one `h1` through `PageHeader`. When its string title equals the page name the top bar already shows (`ShellPageTitleProvider`), the h1 stays for assistive tech but is visually hidden, so the name is never printed twice. Do not skip heading levels.
- Keep dashboard copy short; detailed debug text belongs in drawers.

## 4. Spacing & Layout

### Scale

All spacing is on a 4px base: 4, 8, 12, 16, 20, 24, 32, 40, 48, 64 (`1, 2, 3, 4, 5, 6, 8, 10, 12, 16`).

| Context | Value |
|---------|-------|
| Page padding (`PageContainer`) | 16 sides, 20 top, 40 bottom on phones; 32 sides and top from `md`; 40 sides and top, 64 bottom from `lg`. Max width 90rem (1440px at the default font size) |
| Viewport-fit consoles (`FullPage`) | 16 / 32 sides, 16 / 24 top; `h-shell` height from `md`; max width 1920. Logs and Audit narrow it to 90rem with 40 sides from `lg` (`lg:max-w-[90rem] lg:px-10`), so every page shares one content width and edge |
| Page header → first content | 32 (`PageHeader` carries `mb-8`) |
| Between page sections | 48, 64 from `lg` (`PageContainer` is `space-y-12 lg:space-y-16`) |
| Section title → content | 16 (`Section` is `gap-4`) |
| Card header / body | `px-4 py-3` with a 1px rule below / `p-4` |
| Table | header 36; rows 40 default, 32 dense; cells `px-3 py-2`, first and last cells 16 inset |
| Form | label → control 6, control → hint or error 4 |
| Shell | top bar 48; rail 208 (56 collapsed); bottom tab bar 56 plus the safe-area inset |
| Controls | buttons 28 (`sm`) / 32 (`md`) / 36 (`lg`), at least 40 tall below `md`; inputs 32 (`sm`) / 36 (`md`); nav items 36; segmented control 28 / 32 outer on desktop, 40px segments below `md` |
| Touch | icon buttons and top bar controls are 44×44 below `md` |

### Layout rules

- Use `PageContainer` for route width and `Section` for page grouping. Separate sections with space, not rules or boxes.
- Cards collapse to one column on phones; avoid forced `flex-row` headers unless the content fits.
- A card is as tall as its content. No `min-h`, `h-[50vh]` or stretched grid cells to fill space.
- Prefer fewer groups with clear hierarchy over dense metric grids. Put raw logs and verbose diagnostics in drawers.
- Phones stay short: usage table rows stack and repeated cards collapse into rows, so no page turns into a multi-thousand-pixel scroll.
- A composite gets its own phone arrangement, not the desktop one squeezed: a phone is tall and narrow, so the pleasant internal composition differs. Below `md`, framed groups drop their frame and read as sections separated by space (Overview usage group, Latest requests); list-like tables become rows that run edge to edge (`-mx-4`) between two `border-row` rules (audit entries, the plugin catalog as two-line rows: name and use count, then where it runs and what it is; plugin hooks); wide tables reflow into one card per item (API keys below a 42rem section: checkbox, label and revoke, then the key ID, then last 4 · issued · last used); window grids read one line per window (Quota rows, the Overview upstream usage table).
- Check layouts at 390px, 768px and 1440px.

### Radii

| Token | Value | Use |
|-------|-------|-----|
| `rounded-xs` (`--radius-xs`) | 2px | Stacked bars, tiny tags, skeletons |
| `rounded-sm` (`--radius-sm`) | 4px | Buttons, inputs, badges, segments, nav items, menu items, in-card wells and inline notices |
| `rounded-md` (`--radius-md`) | 6px | Cards, dialogs, popovers, toasts, tooltips, page banners |
| `rounded-full` | — | Status dots, switches, the theme pill and the sidebar count pill. Never bars or tracks |

Usage meter tracks and fills are square (no radius).

## 5. Components

Primitives live in `src/components/ui/`: `primitives.tsx` (Card, Button, Badge, Notice, Field, …), `UsageMeter.tsx`, `StackedBar.tsx` + `MetricCell.tsx`, `EntityList.tsx`, `DetailPane.tsx`, `charts.tsx`, `Select.tsx`, `Table.tsx`, `Tabs.tsx`. The shell lives in `src/components/layout/`.

### Shell

- **Rail** (`lg`+): 208px on the ground with a 1px right line, sticky to the viewport; collapses to 56px with ⌘B or the header toggle (the width snaps, labels fade). The brand row at the top is 48px so it lines up with the top bar: brand mark (the let-gate — two squared bracket "c" shapes forming a gate, one accent lane through it) and "cc-lb", with the collapse/expand `IconButton` (`PanelLeft`; "Collapse sidebar" / "Expand sidebar", `aria-expanded`, ⌘B in the tooltip) right-aligned beside the wordmark when expanded and directly under the mark when collapsed. Then nav groups with `text-overline` headings, then the footer: the 11px version line. The phone "More" sheet omits the toggle.
- **Nav item**: 36px, 14/500 `text-muted`; hover `overlay-2` fill and full ink. Active (`data-status="active"`, `aria-current="page"`) is the `selected` fill with full ink, and stays filled on hover; no edge rule. The Upstreams item carries the reconnect count pill (`warn` / `danger` at 15% with `*-text` numerals; a 6px dot when collapsed).
- **Top bar**: 48px, sticky, on the ground with a 1px bottom line. Left: the page name in `text-title-section`, joined by the brand mark below `lg`. Right: Search (⌘K) field, identity (name and kind from `xl`, a popover below), API connection status (dot + word; the healthy "Live" word hides on phones, other states always show their word), and the Night / Day theme pill. The rail toggle lives in the rail's brand row, not here.
- **Bottom tab bar** (below `lg`): fixed, 56px plus the safe-area inset, on the ground with a 1px top line. Overview, Upstreams, Principals, Logs and More; 16px icons over 12px labels. The active tab (and More while one of its pages is open) takes the `selected` fill and full ink; no edge rule. More opens the full navigation as a left sheet. Page titles stay in the top bar only; `main` pads by `--shell-bottom` and toasts sit above the bar.
- `h-shell` is the viewport minus the top bar and, below `lg`, the tab bar; use it for viewport-fit consoles.

### Meters

`UsageMeter` (`UsageMeter.tsx`) is the one quota instrument. There are no arc gauges or dials. It is static CSS; nothing animates.

- The fill is what is **used** of the window, clamped to 0–100, on the meter track, colored by `quotaSeverity(used, pace)`: `text-muted` ink while healthy or on pace, `warn` and `danger` fills at the pace-gap marks. A non-zero reading draws at least 1% wide; no reading or 0% draws an empty track. The track's one mark is the pace tick: a 2px full-ink (`text`) line centred on `pacePct`, 2px taller than the track on each side, plain ink rather than a severity or window color so it reads on any fill.
- `size="sm"`: a 4px bar for dense rows (the Overview usage table). `size="md"`: a 6px bar with `N% used` (`text-title-card`, severity ink) above it (upstream detail window blocks), or `—` without a reading.
- Credits use the same one-line quota detail layout at 390px, 768px, and 1440px, with the balance in place of the meter.
- `role="meter"` named by `label` (the window), valued 0–100 as used, with `aria-valuetext` "N% used" or "No reading", plus "even pace N%" when the tick is drawn.
- **Pace tick** (`pacePct`): the share of the window already elapsed, so the eye can compare usage with even pace. Pool rows use the server's `pool_pace_fraction` × 100: the weighted mean of each contributing account's elapsed fraction in its own active provider window, with the same plan-capacity or equal weights as pool utilization. A missing pool pace draws no tick; calendar-aligned cc-lb windows never supply pool pace. Per-upstream rows use `quotaCardPacePct` in `quotaWindowVisibility.ts`, which gates `quotaPacePct` in `lib/quotaSeverity.ts` on an observed timed reading with a future reset and no credit state. It returns `null` for untimed windows (Extra usage), missing or expired resets, and future windows not yet open. The tick appears on quota bars, never history charts. A `PaceLegend` key — a tick glyph and "even pace", the rule in its `title` — sits in the usage table's footer. In the Quota section's description it appears only after loading, when at least one visible canonical row actually has a pace tick. Empty states, period-unknown meters, credits and not-started rows never imply a pace.
- Quota bars are only ever this component. Window identity colors never fill it.
- **`StackedBar`**: breakdowns (latency attribution, token usage), not quota. 4px (`xs`), 6px (`sm`) or 8px (`md`), `rounded-xs` track, square segments in a `gap-px` row with `min-width: 2px`, so the track shows between them. Segments always scale within their own bar, never across rows. Renders nothing when every segment is zero. The `xs` bar is the in-cell composition strip under a `MetricCell` number; larger sizes live in drawers and popovers.

### Card and Section

- **Card** (`Card` + optional `CardBody`): a self-contained object with its own header or actions — a chart, a table, a form group, a detail block. Flat `panel` fill, 1px line, `rounded-md`. `CardBody` owns `p-4`.
- **Section** (`Section`): a flat page region on the ground with a `text-title-section` h2, optional `text-body-sm` muted subtitle, and no box. Use it for groups of peers (quota windows, the upstream usage table, "Used by" lists) and around page-level tables that already have a frame.
- A section title and a card title never share a size.

### Button

| Variant | Look | Use |
|---------|------|-----|
| `primary` | Solid accent with `accent-ink` text; `accent-hover` fill and line on hover (no brightness filter) | One per view: the commit action (Save, Create, Continue). Not "New" in list headers |
| `secondary` (default) | Transparent with a 1px `border-strong` line; `panel-strong` on hover | Toolbars, paired actions, most actions |
| `ghost` | No fill or line; `text-muted` → `text` with the icon-button `overlay-5` hover fill | Tertiary actions, in-row links |
| `danger` | Outline: 1px `danger` line, `danger-text`, hover `danger/10` | Page-level Delete / Revoke |
| `danger-solid` | `danger-solid` fill, white text, darker fill on hover | Only the confirm button of a destructive `ConfirmDialog` |

- Sizes: `sm` 28px / 12px text (tables, toolbars), `md` 32px / 13px (default), `lg` 36px / 14px (dialog footers, mobile). Below `md` every Button is at least 40px tall (`max-md:min-h-10`), whatever its size.
- Icons are 14px in `sm`/`md` and 16px in `lg`, enforced by the Button; use lucide at `strokeWidth={1.75}`.
- Disabled is the shared `control-disabled` utility (`index.css`), never opacity: `text-disabled` ink (about 2.9:1 — legible but a clear step below `text-faint`, so the control reads unavailable at a glance), transparent fill, a dashed 1px `border-disabled` line where the control draws a border, `cursor-not-allowed`, and no hover response. Native controls take `disabled:control-disabled`; elements that carry `aria-disabled` take it as a plain class. A busy (`aria-busy`) Button keeps its normal look (spinner, `cursor-progress`); `control-disabled` applies only to a button that is unavailable. A disabled `primary` renders as a disabled `secondary` until it becomes actionable.
- Paired or sibling actions share a variant and size. No full-width buttons inside desktop cards.
- A toggled toolbar action ("Stop tail") is `secondary` with `aria-pressed`, plus a live dot while active.

### IconButton

Every icon-only control. `label` is required and becomes the accessible name. 44×44 below `md`, 32×32 from `md`; the glyph is 16px. Hover is the one icon/ghost fill, `bg-overlay-5`, with `text-muted` → `text` — shared by `IconButton`, the `ghost` Button, the shell's `TOPBAR_ICON_BUTTON` and the 16px `?` help glyphs; disabled drops both the fill and the text change.

### Badge and StatusBadge

- `Badge`: 20px tall, 12/500 sans sentence case, `px-1.5`, `rounded-sm`. Tones: `neutral` (`overlay-5` fill, neutral text), `ok` (traffic-success text and dot), `warn`, `danger` (tone/12 fill, `*-text`), `accent` (an outlined chip: 1px accent line, `accent-text`, no fill — e.g. "binds pool"), `mono` (`font-mono text-data` on `overlay-4`, for model IDs and key IDs only).
- `StatusBadge`: a status dot plus a `text-label` phrase ("Enabled", "Reconnect required"). Explicit healthy and success states use green traffic-success text and dots; `warn`/`danger` use their `*-text`. No chip, no mono, no uppercase.
- At most one status badge per object header. In lists, status is a dot plus a short `*-text` phrase, not a filled chip. Omit repeated healthy-by-default labels where presence is intentionally conveyed by the surrounding object (for example, enabled rows); do not suppress an explicit success or live state.
- Status dot: `.status-dot` 6px (`.status-dot.lg` 8px in lists), flat and static. Pending warm-up uses the accent `live` dot; connection and request-feed `Live` indicators use the green `ok` dot. State is always carried by text as well. Request-log rows: a static tone dot before the time for non-2xx outcomes; in-flight rows show the `Spinner` in that slot instead, and the whole row's cells pulse (both static under reduced motion).

### Selection

One rule for every list, table and nav:

- Selected: the neutral `selected` fill (`bg-selected`, a clear step above hover) with the name in full ink, `font-medium` in entity lists. `aria-current="true"` on list rows; `aria-current="page"` on nav items and nav tabs. The fill stays on hover.
- Hover: `bg-overlay-2` on list rows and nav items (`hover-bg` on interactive table rows).
- Focus-visible: the standard 2px accent outline. Focus is not selection.
- Never a side stripe: no colored left border, no inset box-shadow, no pseudo-element bar, and never an accent tint as the only cue.
- Applies to the rail nav item, the bottom tab bar, the command palette, `EntityList` rows, `TableRow selected` and the keepalive sessions drawer.

### Tables

Use `Table`, `TableHead`, `TableHeadCell`, `TableRow`, `TableCell`, `TableEmptyRow` and `EmptyValue` from `Table.tsx`, or the `table-header` (on `thead`) and `table-th` (on `th`) utilities for existing markup.

- Header: 12/500 sans sentence case in `text-faint`, 36px, opaque sticky `panel` with a 1px line. No uppercase, no tracking, no blur.
- Body: `text-body` 14px sans. Mono (`TableCell mono`) only for ID, model, path and hash columns. Numbers right-aligned and tabular (`numeric`), units muted at the same size.
- Rows: 40px (32px `dense`), `border-row` divider, `hover-bg` on interactive rows. Selected (`TableRow selected`) is the neutral `selected` fill, kept on hover; no edge rule, no inset shadow.
- No per-cell bars except a `UsageMeter sm` in a quota window cell and the `MetricCell` composition bar. In request tables (Overview latest requests, Logs, per-upstream and per-principal recent requests) latency, tokens and cost are each one right-aligned cell via `MetricCell`: the tabular number on top, an `xs` `StackedBar` of the metric's composition under it (the 4px slot is always reserved, so an empty bar keeps the baseline), and a breakdown `Hint` popover on hover — the cell is a button, so Enter/Space opens the same breakdown. A metric the request never recorded is `EmptyMetricCell`: `—` over the empty bar slot.
- **Tokens cell** (`TokenCell`): `in → out   N% hit` in fixed slots so every row's figures line up down the column: prompt tokens in (cache read + cache create 5m + cache create 1h + native cache-write aggregate (`cache_write_input_tokens`, or zero when absent) + input; the `cache_write_input_tokens_30m` / `cache_write_input_tokens_12h` retention buckets remain in the breakdown and are not added separately) and output tokens out, each a right-aligned 5.5ch slot with its unit in a fixed trailing 1.5ch slot, a faint `→` between, then the cache hit of the prompt (cache read ÷ prompt, rounded down so a partial hit never reads `100%`) in a 4.5ch slot with a faint `hit` word (kept in the cell because the card layout has no header). Every row with prompt tokens shows its hit, `0%` included; only a row with no prompt tokens yet shows a faint `—`. Its bar and popover follow the token composition order; the popover footer repeats `Cache hit of prompt`.
- Compact counts use `splitNum` (`lib/format.ts`): the figure and a separate unit — no unit under 1,000, then `k`, `M`, `B` (lowercase `k`; `M` / `B` capitals so they never read as milli or minutes); three significant digits at most (`2.8k`, `12.5k`, `120k`, `1.2M`). Latency uses `fmtMsCompact` (`ms` under 1s, then `s`, then `m`); cost is `formatCostMicros` (positive sub-`$0.0001` amounts of `1–99` micros read `<$0.0001`, never `$0.0000`, matching `fmtUsdCents`), right-aligned so every row ends on the same edge.
- `RequestEventsTable` column order: Timestamp, Principal, Upstream, Session, Kind, Model, Status, Latency, Tokens, Cost. Session and Kind remain visible even when their values are missing. Below a 42rem container width, each request keeps the three-line mobile card: session, kind, model, time and status; principal → upstream with latency and cost; then tokens and cache efficiency. Wider containers use a fixed-layout table. Principal and Upstream each keep an 8rem floor, and Model keeps 11.75rem (12.75rem at the desktop baseline) so the provider mark, 11-character model-name floor, and a non-default thinking or tier badge fit without clipping; rows carrying both badges drop overflow pills whole in compact slots while the drawer always lists both. Numeric columns retain their compact budgets. When the columns exceed the available width, the table scrolls horizontally inside its container without widening the page. Columns grow toward their desktop baselines; extra desktop width goes to Session, Principal, Upstream and Model. Widths never depend on row content, and every callsite uses the same policy. Full identifiers remain available in the request drawer.
- The Status cell never prints words: the HTTP status as a number, or a 16px `IconButton` (`Unplug` warn for a client disconnect, `CircleAlert` danger for an error on a 2xx) whose `Hint` carries the outcome and HTTP code. An in-flight request leaves it empty (screen readers hear 'In progress'); the timestamp's spinner marks the row.
- The Model cell drops a leading `claude-` in every mode (`sonnet-4-6`, `opus-4-7`) so the family and version survive; the full id stays in the cell's `title` and accessible name. The name yields space first, down to 11 characters; thinking-level and service-tier badges then show whole or not at all (never a clipped pill), and the drawer always lists both.
- Hide a column when every visible row is null, except Session and Kind in request tables (above); show a null cell as `—` in `text-faint` (`EmptyValue`, with a screen-reader label).
- A table inside a card drops the card body padding; the first and last cells keep a 16px inset so the header aligns with the card title.

### Lists at any size

`EntityList` (`EntityList.tsx`) is the one list pane behind Upstreams and Principals. It reads the same with 1 item and with dozens.

- **Split pane**: inside `h-shell`, capped at 90rem and centred like `PageContainer`, the list pane is 360px from `md` (400px from `xl`) with a 1px right line and its own scroll; the detail pane takes the rest and scrolls on its own. Below `md` the page shows the list or the selected item's detail, never both, and the detail carries a back button. From `md` the first visible row (under the current sort and filter) is selected automatically, so the detail pane is never blank.
- **Pane header**: the pane title lives in the top bar (the `PageHeader` h1 is visually hidden), so the header is one row: a faint `text-caption` count line (`15 upstreams · 3 need reconnect`, `37 principals · 2 disabled`) on the left and the Add / New `primary` button on the right. Its outer edge follows `PageContainer`'s gutter (16 / 32 / 40, `pl-4 md:pl-8 lg:pl-10`), and so do the result line and the rows, so list content lines up with every other page's content edge.
- **Toolbar** only from 8 items (`ENTITY_LIST_TOOLBAR_MIN_ITEMS`); below that it is noise. A search field (`Search upstreams`, Escape clears it), one filter `Select` and one sort `Select`, all `sm`. On phones the search is 40px tall and the two selects read as one quiet line under it, filter left and sort right: borderless, transparent, `text-body-sm` muted, 40px tall and sized to their label, so the view controls never outweigh the list. Search is client-side over the name, id and kind or plan. Below 8 items search and filter do not apply; sort always does.
- **URL state**: `q`, `filter` and `sort` live in the route search params with zod defaults, and defaults stay out of the address bar. Changing them replaces history and keeps `selectedId`; a selected item the filter hides stays open in the detail pane.
- **Result line** while search or a non-default filter narrows the list: `Showing 4 of 37` (`role="status"`) and a ghost `Clear` that resets search and filter, not sort.
- **No match vs first run**: when items exist but none match, a centered `No principals match "abc"` (or `No principals match this filter`) with `Clear filters`. When nothing exists at all, the page's own first-run empty state shows instead.
- **Keyboard**: the list is one tab stop (rows are `tabIndex=-1`). ArrowUp, ArrowDown, Home and End move the selection from `md`, scrolling it into view within the pane only. On phones they move a highlight (`overlay-2` + accent outline) and Enter or Space opens the detail. `/` is not bound; ⌘K is the palette.
- **Rows**: full-width buttons, min 52px, `rounded-sm px-3 py-2`, two lines. Line 1: the name (`text-body`, truncated) with one tabular figure on the right. Line 2: a faint `text-caption` caption with compact tabular facts on the right. The full value sits in `title`. Disabled items read muted until selected.

Upstream rows:

- Line 1, right: the highest used % across the subscription windows, in severity ink; nothing for API-key upstreams.
- Line 2: `Disabled` (muted) for a disabled upstream; otherwise, when there is a reconnect nudge or health problem, a status dot and phrase in `warn-text` / `danger-text`; otherwise the provider plan (`Claude Ultra`, `ChatGPT Pro 200`, `Google AI Ultra`) or `API key`. List captions, search, detail badges and connect cards share one provider-plan formatter. ChatGPT plans use OpenAI's published names: `prolite` / `pro` / `promax` are `Pro 100` / `Pro 200` / `Pro 500`. Reported Gemini plan names take precedence; unknown identifiers remain readable, and only a missing plan falls back to `Subscription`. Right: the per-window facts `5h 12% · 7d 87% · Fable 10%` rendered as three fixed columns (`5h`, `7d`, `Fable`), each a constant faint label over a right-aligned 4.5ch figure slot, muted while healthy and severity-colored by `quotaSeverity` — so every row puts each window's figure at the same x. A missing window keeps its (invisible) cell rather than collapsing the column. A Gemini group placeholder (see **Quota** rows) keeps its visible label over a faint `—`, with `Not reported` / `No reading` as its screen-reader text and `title`; it keeps its column even when every row's window is `absent`. A retained Gemini reading (see **Quota** rows) shows `Stale` in `warn-text` in place of its figure, with `Stale reading, <age> ago: last reading N%` as screen-reader text and the last figure in `title`; it never counts toward the row's peak figure or quota severity.
- **Filter:** All upstreams / Needs attention / Disabled / Subscription (OAuth) / API key. Sort: Needs attention first (default) / Highest usage / Name. An enabled upstream needs attention when it has a status problem or any window has warn or danger quota severity; a disabled OAuth upstream still needs attention when it has a reconnect nudge. With a valid window pace, quota warns at a 10-point pace gap and is danger at a 30-point gap; there are no absolute `used` thresholds, so a window without pace never colors. The default sort ranks terminal OAuth reconnect nudges first, then danger status or quota, then warn status or quota, then healthy, then disabled; ties go to the most-used window, then name.

Principal rows:

- Line 1, right: requests in the selected shared range (muted, tabular; `—` when none), from one per-principal usage query for the whole list — the same `1h` / `6h` / `24h` / `7d` preset Overview's Top principals uses.
- Line 2: `Disabled · ` (muted) when disabled, then kind · `Any model` / `N models` · `No limits` / `N limits`. The revision lives in the detail, not the row.
- Filter: All principals / Enabled / Disabled / Human / Machine / Admin. Sort: Name (default) / Most active. There is no "recently updated": principals carry no update timestamp.

### Detail pane

`DetailPane.tsx` is the one selected-item detail behind Upstreams and Principals; both pages compose the same exported pieces, identically.

- **`DetailPane`**: the pane's own `@container` scroll area (`min-w-0 flex-1 overflow-y-auto`). From `md` the `header` stays pinned at the top; the body (`@container/detail`, 40 / 64px bottom padding) stacks an optional `notices` block (incident notices, page-level actions) then the sections at 24px (`md`: 32px) intervals. Header and body share a 16 / 32px horizontal inset, with `PageContainer`'s 40px on the right from `lg`, so the pane's content ends on the same edge as every other page's content.
- **`DetailHeader`**: identical shape for every entity; sticky from `md` only (on phones a pinned header would hold a quarter of the screen, so it scrolls away with the body). Narrow panes (phones, and split panes under `@2xl` / 42rem): the first row holds the 44px `All upstreams` / `All principals` back button (phones only) on the left and the actions on the right, then the entity name gets a full-width line. Wide panes: the name on the left, the actions on the right. The name is the pane's one `h2` (`text-title-page`) with its kind/plan `Badge` and at most one exception `StatusBadge`; the actions are the `Enabled` compact `ToggleSwitch` (with an `Enabling...` / `Disabling...` pending status) and a `danger` `sm` Delete button, in that order on both pages. Then one muted `·`-joined meta line ending in the mono ID with a copy `IconButton`. It sits over `bg-bg` and gains a 1px `border-subtle` bottom line once the body scrolls under it. `DetailHeaderSkeleton` is the loading placeholder with the same geometry.
- **`DetailSection`**: one titled region per pane section — a full-width 1px `border-subtle` rule, 20px (`md`: 24px) above the title, then a `text-title-section` h3 with a one-line muted `description` and an optional `action` (on the title's line while both fit, wrapping under it otherwise), then the content 12px below. `collapsible` makes a `details` disclosure closed unless `defaultOpen`, with a Show/Hide + chevron summary. Each section is its own size container.
- **`DetailSectionGrid`**: lays sections out in reading order — one column, then two equal columns (48px gap) once the pane body is 56rem wide. Sections in one row share its top so their rules line up; `span="full"` takes the whole row. The row gap equals the body's section interval, so the rhythm never changes. Pair only sections of similar height; anything wide or much taller spans full.
- **`DetailRows` / `DetailRow`**: settings as label / value / action rows between `border-row` dividers (bordered top and bottom). From the pane's `@lg` width a row is a three-column grid: 12rem `text-label` faint label (with a muted caption `description`), then the value, then the action. The value stays `text-body text-text`, so the eye lands on values, not labels.
- **`DetailFacts` / `DetailFact`**: a `dl` of small related facts in 2 columns, 3 from `@2xl`, 4 from `@4xl` — faint label over value with an optional faint `hint`. `Field` labels stay `text-muted`.

In the Upstreams list, a current OpenAI balance sits after the quota figures on the same caption line: a `Coins` icon (lucide, 12px, muted) and a whole balance, with `Credits` available to assistive technology.

The upstream detail reads: notices (reconnect / key / apply failure / billing), then for OAuth upstreams **Quota** and **Quota history** (with its own range control) — API-key upstreams get **API usage** instead (a this-month credit strip: Tokens used, Credits used, Balance; then a chart toolbar and the chart) — then **Recent requests**, all full width. The header shows the provider plan, account email (or account name when email is absent), and the reported Anthropic organization, bound ChatGPT workspace ID or Gemini project ID. Each identity value appears once. **Account metadata** holds remaining facts, including an account name not already in the header. Missing fields are omitted.

Anthropic OAuth continues with **Credential** and **Account metadata** side by side (Account metadata is collapsible, open whenever a credential is bound so the pair has no hole; its facts include a humanized billing type, `stripe_subscription` → "Stripe subscription"), then **Warm-up** full width. Credential and Warm-up use status tones to distinguish enabled or healthy, attention or retrying, and failed or reconnect-required states. A disabled OAuth upstream still shows its reconnect notice. OpenAI and Gemini use **Connection** for the effective endpoint and connection loading or error state only, with the **Connect** or **Reconnect** action on the section header; account identity and plan are not repeated there. Their **Account metadata** section appears when remaining facts or a metadata loading or error state exist. API-key ends with **Access** full width: `Endpoint`, `Workspace` and `Usage data` rows. Every kind shows the effective endpoint as an `Endpoint` row (the provider default or custom URL, with `Change`) — Access row 1 for API keys, the Credential footer for Anthropic OAuth, and Connection for OpenAI/Gemini OAuth.

The **Quota** section's `Reset quota` action (`LimitResetAction`) is always visible. Recorded activity remains accessible without stored OAuth credentials. Each entry opens the coupon confirmation for known positive owned inventory, including temporarily unusable coupons; empty, unavailable or disconnected inventory opens History. A pending reset takes priority. A table click preserves its known inventory count; unknown inventory opens History while the current inventory check continues independently. Later polling never changes the surface being read; newly discovered coupons are available through an explicit View coupons action.

**Quota** rows (`QuotaWindowRows`) list every web-visible window the API reports in `QUOTA_WINDOW_ORDER`: 5h, 7d, Gemini and Claude·OSS windows, 7d (Fable), 7d (Sonnet), 7d (Opus), Extra usage, and Credits when OpenAI reports credit state. `absent` windows are hidden; Anthropic 5h and 7d show an unobserved placeholder before the first quota lookup, while OpenAI and Gemini need an observation. The exception is a Gemini quota group (`gemini_5h`/`gemini_7d`, `third_party_5h`/`third_party_7d`, `geminiGroupPlaceholderState`): when one window has a fresh or stale numeric reading, its sibling stays as a neutral placeholder row — window swatch and label, then a muted `Not reported` (sibling `absent`, with a hint that its usage is not inferred from the other window) or `No reading` (sibling `unobserved` or missing) spanning the meter and reset columns so a squeezed meter track never clips it, with no meter, pace tick, reset or number. A 100% weekly reading never implies a 5h value. A group whose windows are all absent or unread stays hidden. A Gemini group reading observed before its group's newest observation (the sibling canonical window or a same-group period-unknown meter, `geminiRetainedReading`) is retained from an earlier poll that did not report the window, whatever its `state`: the row keeps its meter and `N% used` in neutral ink, names the meter `…, stale reading`, draws no pace tick (nor a pace legend for it), and replaces the reset with `Stale · <age> ago` in `warn-text` with a hint. Extra usage is shown only when enabled with a finite positive monthly budget. Timed windows use a `UsageMeter` with `N% used` (severity ink) and reset facts; Extra usage shows its credit amount and budget. Credits combine API `overage` and header `unified` observations without treating a newer balance as a newer availability flag. Period-unknown provider meters follow canonical rows, including when all canonical windows are absent: a neutral swatch, truncated monospace model or bucket identifier with its full title, quiet "Period unknown" cue, neutral used percentage and no pace tick or severity threshold. A future provider reset uses the same localized countdown; a missing or past reset stays quiet, never "Not started". All rows share one five-column subgrid — name, flexible meter or balance, then reset prefix, value and suffix — without fixed label width or column gaps. No latest row or an empty windows list without raw meters shows "No subscription quota data for {name}". When every provider canonical window is explicitly absent, show "Not offered"; incomplete or unobserved non-visible windows show "No quota reading yet". Only a settled list of rows shows the freshness caption, considering canonical windows and raw meters together; empty states and loading show neither freshness nor a pace legend.

The Credits row leads with the `Coins` icon (12px, muted) instead of a window swatch, matching the Upstreams list caption, the pool legend row and the Quota history credits chart.

The principal detail reads: **Cache keepalive**, **Recent requests**, **Router**, **Shape**, **API keys**, and **Access**, each full width. Shape is a plain section, always expanded.

### Cache keepalive sessions sheet

- **Split pane**: the sheet title, summary and toolbar stay fixed. From `md`, the session list and detail pane scroll independently; the detail header stays sticky inside its pane. Below `md`, show the list or the selected detail, with a shared ghost `Button` labelled `Back to sessions`, a lucide arrow and a 44px minimum touch target. Other drawers keep their default body scroll.
- **Summary**: a quiet three-column strip, **Net**, **Saved**, **Spent**, with each label above its value. Show a qualification line below only when needed (`Price unknown` or a follow-up evidence qualification). The range selector sits on the right from `md`; on phones it sits above the strip. No scope note or provider hint.
- **Session rows**: truncate the identifier, retain distinguishing ID tails, and write `1 renewal` / `N renewals`, never `N×`. Use filled `Badge`s with client-facing wording: `scheduled` and `renewed` → **Warm** (`live` / accent); `in_request` → **In use** (neutral); `cancelled` → **Returned** (`ok` / green); `capped` → **At limit** (neutral); `expired` → **Expired** (neutral); `failed` → **Failed** (danger); `not_tracked` → **Not tracked** (neutral). An error overrides the row's tone to danger. Internal states, filters and API values stay unchanged.
- **Detail header**: three lines — session identifier, lifecycle label and last-request time; Net with Saved and Spent; then follow-up outcomes. Show nonzero outcome counts visually and keep every count available to assistive technology. Money and time use sans tabular figures; IDs stay mono. Money at or rounding to $0.10 and above keeps two decimals; smaller amounts retain up to four decimals without trailing zeros.
- **Renewal history**: sessions with a timeline rail do not repeat a Renewals table. Each pulse opens details on hover, focus or tap; clicking pins it, and Escape or an outside click closes it. Details contain hit/miss, the full timestamp with timezone, time since the last request and renewal, Spent, per-renewal Net and Follow-up. Miss marks use `warn`, not danger. Match retained turns by cycle ID and ordinal first, then by the nearest timestamp within three seconds. Mark estimated per-renewal spend on synthesized legacy rails with `≈`; unmatched turns remain in Additional evidence. A compact caption carries the renewal count, spent amount and duration; the track is `rounded-xs`. Sessions without a rail, including 12h sessions, keep a cycle-grouped renewal list.
- **Pause and completion**: **In use** means a real request has paused renewal. Explain the pause even when retained renewal history is present. If its deadline passes without recorded completion, show **Expired** with the neutral explanation “Request did not complete before its deadline”, without inferring an abort or error. In use stays visible but is not included in Renewing now. Keep known final causes visible without a cancellation prefix, such as “A new request arrived”; omit the reason box when the cause is unknown.

Follow-up evidence is separate from renewal scheduling. A paid current cycle
stays “Follow-up pending” while a request pauses renewal, including when the
request marker expires before the cache does. Its neutral rail endpoint is the
observation time, not a scheduled renewal or request deadline. Matching evidence
resolves it; otherwise the evidence window ends at the last renewal's own TTL.
In use and expired request markers never advertise a next renewal. Empty
paused cycles do not invent a renewal or a pending follow-up.
The same evidence TTL applies when renewal scheduling is still active: an
overdue job does not keep a paid renewal's follow-up window pending. Scheduling
state and next-renewal information remain independent of that evidence outcome.
Retained legacy turns remain visible, but timestamps alone do not assign them to
the current cycle. A legacy turn needs its own cycle identity or matching renewal
evidence carrying that identity before it contributes current-cycle pending
flags or counters. Unidentified historical gaps never inherit the current job's
scheduled time.

Router Basic shows **Prefer subscription upstreams** when an allowed OAuth upstream in the selected provider scope supports subscription quota. It selects using subscription quota and supported cache-cost evidence, with API keys as fallback. Provider scope controls visibility only; the switch changes the principal's single router chain across providers. API-key-only scopes hide the shortcut while saved entries remain editable in Advanced. The existing switch applies immediately with Undo.

On both detail panes, **Recent requests** shows the feed's tail status as a `FeedLiveStatus` badge in its `DetailSection` action, on the title's line while both fit.

### Overview

The Overview leads with how usage moved, then who is using it. Top to bottom (`routes/index.tsx`): the incident banners (`LiveTailFailureBanner`, `OAuthReconnectSummary`), `PageHeader`, then either the first-run checklist alone or the sections below.

1. **Usage**: one group that binds the page's single range control to everything it scopes, framed from `md` (`rounded-md`, 1px `border-subtle`). Its header row holds the `Usage` h2 and the `SegmentedControl` range (`?range=`, shared non-Logs default `7d`; on phones the four presets share the full width as equal segments, one row under the title). Three blocks (`UsageBlock`: a `text-title-card` h3 with no subtitle; the range control already names the range) stack inside it between 1px `border-subtle` rules from `md`. Below `md` the group has no frame and no rules: the blocks are sections separated by space at the page inset, and the Top principals table runs to the screen edges with its cells kept readable.
   - **Pool quota usage**: pool used % per window (5h, 7d, 7d (Fable)) over the range — quota charts draw no threshold line. 200px tall on phones, 240px from `md`, 320px from `lg`. Each legend row shows the window's chip and name, its usage meter with server-weighted account pace, its current `N% used` (`font-medium`, pace-relative severity ink) and `Resets in`: the countdown to the soonest upcoming account reset from `next_reset_unix_secs` (absolute time in `title`), not a reset of the whole pool. Without an upcoming account reset it shows `—`. There is no threshold swatch. Nothing sits under the plot: the title carries a question-mark `HelpIcon` whose hint states the weighting (plan- or equal-weighted, with the plan note) and any upstreams with unknown capacity, and a legend row whose readings are stale or retained carries a warn-tone `HelpIcon` (`TriangleAlert`) whose hint lists those caveats. Pool surfaces print neither the provider reading's age nor a snapshot count or range.
   - Multi-provider pool cards use the same legend caveat icons, carry the section's weighting help next to the `Pool quota usage` title (Anthropic plan-weighted, other providers equal-weighted), and always end with the chart, so the charts in one row share a baseline and plot width. OpenAI's pool credit balance is a legend row, not a chart series: a `Coins` icon and `Credits`, no meter, the integer balance in the Used column, and a warn hint when only some accounts reported. Equal-weighted provider cards take their current legend and compact headline from the fresh-only current reading, independently of the historical series. With no fresh reading they show `—`; recorded stale periods remain chart gaps.
   - Gemini pool legends (multi-provider card and the Gemini provider page) follow the same group rule (`poolGroupPlaceholders`): a group window left out of the pool while its sibling is shown keeps a legend row with its chip and label and a muted `Not reported` or `No reading` spanning the meter, Used and Resets in columns. `Not reported` means every account proves the window absent: the server omits that window from `/aggregate` and keeps it in the live `/pool-history` reading with `eligible_upstreams` 0 (older all-`absent` aggregate lots count too); any other missing window reads `No reading`. It has no meter, pace, figure or reset, never becomes a chart series, and never counts toward the headline.
   - Gemini pool cards (multi-provider card and the Gemini provider page) present `/pool-history` as reported: retained readings never change the legend figure, headline or chart. `/aggregate`, `/pool-history` and `/latest` poll independently, so the pool figure cannot be attributed to individual accounts' readings. Instead, the affected window's legend caveat hint states a `/latest` fact in plain words: `2 accounts' readings are from an earlier poll`, counting enabled accounts whose own `/latest` row holds a retained reading (`poolRetainedAccounts` over `geminiRetainedReading`, so a later poll that returned only period-unknown meters counts too). The rows come from the page's Upstreams query: while it is pending nothing is said; when it failed every window's hint reads `Couldn't check for retained readings`.
   - OpenAI and Gemini plots hold a numeric recorded tail to the response time only within the 3,900-second heartbeat carry bound, when that window's oldest current observation is within its supplied age limit, no member is stale, and utilization remains within the recording deadband. The held value stays the recorded value; current legends remain independent. Recorded null tails and earlier null intervals stay gaps, and synthetic points never count as snapshots.
   - **Traffic**: five KPI readouts with sparklines (Requests/s, Tokens, Cost at list price, Avg latency, Error rate) as cells of one grid (2 columns, 3 from `sm`, 5 from `xl`) separated by 1px left rules, sharing one hover index and a hover tooltip. Values never truncate: Requests/s reads `<0.01` for a nonzero rate below 0.01 (`formatRate`); Tokens is compact (`fmtTokens`); Requests/s and Cost switch to `splitNum` units at or past a million. Whenever the visible figure is compacted, the exact figure is its `title` and screen-reader text. Tokens is the one two-series tile: total tokens in the neutral KPI ink and the cache-miss % (0–100 on its own scale) as a dashed amber (`--color-series-cache-create-5m`) line, named by a legend under the value (`Tokens 45.2k`, `Cache miss 12.3%`). A range without requests still shows the five readouts, each charting a flat zero line across the range.
   - **Top principals** (`View all principals` link to `/principals?sort=active`): a table of every principal with requests in the range, ranked by virtual cost, initially showing the top 10 and expanding to the full result set with an optional name filter — Principal (links to its detail), Requests, Tokens, Cache hit, Cost and Share. Cache hit is the window's cache read over every prompt token (`cacheHitRatio`: cache read + cache create + uncached input), rounded down; it is neutral at 90% or more, amber from 80% to below 90%, red below 80%, and muted when there are no prompt tokens. Token units (`k`, `M`, `B`) use categorical colors while the number stays neutral. Cost is a request-table `MetricCell` whose bar starts at the cell's left edge and scales relative to the largest cost in the full result set, with a fixed two-decimal table value and the exact amount in its details; cost breakdowns list only positive categories. Both Top principal and request cost figures mute only right-padding fractional zeros; the decimal point, significant digits, and whole-number zeros stay primary, and request cost keeps its existing precision.
2. **Upstreams** (`Section`, full width, outside the Usage group because it reads "as last observed", `Manage upstreams` link): `UpstreamUsageTable layout="shared"`, one row per upstream with columns Upstream, 5h, 7d, Credits (only when an OpenAI row carries credits) and coupon inventory. The 5h and 7d columns are generic durations and always render, even when every row is one provider or no row reports a 5h figure. Each row maps its own windows into them and never sums or averages them: Anthropic `5h` → 5h and `7d` → 7d, with a model-specific `7d_fable` window stacked under 7d as `All models` and `Fable` slots; OpenAI `5h` / `7d`; xAI weekly → 7d; Gemini lists `Gemini models` (`gemini_5h` / `gemini_7d`) then `Claude & GPT-OSS` (`third_party_5h` / `third_party_7d`) as sub-labelled slots, in the same order in both columns. Each slot is its own reading with its own meter, pace tick and reset caption; stacked slots are separated by `divide-row` rules, never boxes, and the sub-label carries the full window name in its `title` and screen-reader text. A Gemini group with a reading in one duration keeps its other duration's slot as a neutral placeholder (`Not reported` for an absent window, `No reading` for an unobserved one): no figure, meter, pace or reset, and never a figure inferred from the other duration; a group with no reading in either duration is hidden. A cell with nothing to show says why: a faint `—` read as `Not offered` for proven absence (an absent Anthropic or OpenAI window, or a Gemini upstream whose four windows are all absent with no raw meters, the detail pane's `Not offered` rule), otherwise `No reading`; never a blank. API-key rows span the window columns with `No subscription quota`. While quota loads, each row shows only 5h and 7d skeletons (plus Credits when an OpenAI row exists). Provider pages (`/providers/$provider`) keep the provider layout: each provider's own windows as columns (Anthropic 5h, 7d, 7d (Fable); OpenAI 5h, 7d, Credits; Gemini `Gemini 5h`, `Gemini 7d`, `Claude·OSS 5h`, `Claude·OSS 7d`; xAI 7d or 1mo). The name cell adds a dot and status phrase only when something is wrong. Each single-window cell is `N%` with a muted `used`, a `UsageMeter sm` and a muted reset caption (`resets in 3h 12m`, absolute time in `title`); no limit-status text. A stale reading, in either layout, is never shown as current: its caption becomes `Stale · 12m ago` in `text-warn-text` (observed time and reset in `title`), its meter name ends `, stale reading`, and it draws no pace tick or pace-relative severity. A Gemini reading retained from an earlier poll than its group's newest observation (its sibling window or a raw meter of the same group, `geminiRetainedReading`) reads the same way even when `/latest` calls it fresh; readings observed at the same time stay current. Order: needs attention, subscription, API key, disabled; most used first inside each group. Up to 8 rows show; past 8 the rest sit behind an inline `Show all N` / `Show fewer` toggle (`aria-expanded`). Rows link to `/upstreams?selectedId=`. The row composes by the container's width: narrow (phones), the name line, then one line per column — its label (4.5rem), `N% used` and the reset caption on the right — over a full-width meter, with a stacked cell repeating its column label above its sub-labelled slots; from `@xl` the columns sit side by side under the name, each repeating its label; from `@4xl` one table row under a header.
   - **Coupon inventory** belongs in a small ticket-count column (`Ticket × N`) in the Overview **Upstreams** table only when at least one visible upstream supports limit resets (`anthropic_oauth` or `openai_oauth`); Gemini-only and API-key-only views omit the `Coupons` column, row padding, and fleet inventory polling. Even in mixed tables, only supported rows render a coupon button. Each supported row uses its own cached provider observation from the shared fleet query, without cross-row account deduplication. Active remaining coupons remain counted while paused, on cooldown or unsupported by the current plan; inventory is separate from immediate usability. Missing or stale observations remain unknown rather than zero. Principal tables carry no coupon controls or allowlist-based aggregation.
   - The coupon ticket button fits its icon and count with 4px padding. Do not stretch it to fill the coupon cell or impose a larger minimum height; the narrow column is not a full-row action.
   - **Coupon action** uses a compact confirmation modal with content-width small buttons. The selector shows coupon type and remaining count; Fable uses the Fable series color in both the list and selected value. The main content shows every relevant quota's current usage, expected change, and reset-time behavior, without uncertain effect placeholders for known Anthropic/OpenAI coupon scopes (models outside `clears` stay `Unchanged`; an unobserved 5-hour window is omitted for Fable grants). Expiry uses relative time with an exact-time tooltip. Fable giveback on shared `Weekly` remains qualitative (`Fable portion restored`) without subtracting independent quota percentages to fabricate a number, while `Weekly (Fable)` resets to `0% used`. Keep undocumented provider scope fields and secondary metadata in collapsed Details (whose `Scope:` line also includes `Weekly (Fable portion)` for Fable coupons). OpenAI's manual-use condition is shown beside its disabled action when it is not met. History opens a separate drawer and returns to the confirmation without submitting a claim. History distinguishes consumption from usage-refresh outcomes; missing outcomes remain unknown.
   - The confirmation uses the standard medium modal width. Group expiry with the selected coupon. Align quota, current usage, and expected outcome in shared columns; emphasize changes and keep unchanged outcomes secondary. Each quota's reset caption spans the comparison row. Place eligibility notices immediately above the wrapping footer action row, after Details, so a disabled action and its reason remain together.
   - **Coupon guidance** appears above the confirmation actions as one inline `Notice`: caution advice uses the warning tone and a specific, nonblocking title; a useful-now recommendation uses the info tone. For Fable grants, fresh `Weekly = 100%` with `Weekly (Fable) > 0%` yields an informational `useful_now` notice (and counts toward limit nudges and initial coupon selection after direct full resets), fresh `Weekly = 100%` with `Weekly (Fable) = 0%` yields a `scope` warning, fresh `Weekly < 100%` with `Weekly (Fable) = 0%` (and no 5h usage) yields `nothing_to_restore`, and sub-full positive Fable usage still follows standard `wait`, `save` (when both `Weekly` and `Weekly (Fable)` meet the pace margin and outlive expiry), and `expiry` rules while remaining quiet (`null`) otherwise. Only stale or missing runtime quota/expiry/reset data produces an `unknown` warning. Guidance never disables Use or changes provider eligibility. Provider restrictions, cooldowns, errors and unresolved claims take priority and suppress guidance. A named guidance group contains one polite `status` region, never an alert. Guidance uses the selected credit's expiry and observed quota data, and remains frozen while a claim is in flight.
   - Closing coupon confirmation or History returns keyboard focus to the button that opened the workflow. Switching between confirmation and History keeps focus inside the active overlay instead of restoring it to the page.
3. **Latest requests (any time)**: a shared `RequestEventsFeed` presents newest message requests with their failure and retry state. The section shows the feed's tail status as a `FeedLiveStatus` badge (`Live`, `Paused`, `Offline`, `Reconnecting…`) at the start of its subtitle. Overview runs the feed's bounded `infinite` history in a fixed-height scroll slot (`h-96`, capped at `60vh`, at least `min-h-48`, scrolling inside): it retains at most 500 rows, reveals them 50 at a time as the slot scrolls to its end, and fetches an older cursor page only when the retained rows run out; live arrivals take the head and drop the oldest rows past the cap. Overview keeps both Principal and Upstream columns; entity-scoped panes omit only their own entity column. A card from `md`; on phones the rows run to the screen edges.

### List-price completeness

Unavailable pricing is a neutral instrument state. Use `text-text-faint` or
`text-text-muted`, never warning or danger colors. Keep the same facts at 390px,
768px and 1440px in both themes. Qualification captions wrap without truncation;
bounded KPI figures may truncate oversized digit runs only when the pricing
qualifier (such as `+`) stays visible inline and the exact qualified amount
remains in `title` and accessible text. Essential state stays visible without hover.

Rollup classification is forward-only. Existing totals and old-worker deltas
retain an unclassified remainder, even when raw request events survive.
There is no historical pricing recovery. A positive remainder is `partial`
only with at least one priced request or positive recorded cost; otherwise
it is `unknown`, regardless of token totals or unpriced/unmetered counts.
Zero tokens and zero cost never prove an incomplete legacy range unmetered.
Preserve known positive totals, and qualify priced-zero subtotals with gaps.
Old readers may still render missing prices as zero; this contract requires
the updated reader as well as updated rollup workers.

- A range with no requests has no cost reading. `unpriced` shows `—` with
  `List price unavailable`; `unknown` shows `—` with `Price unknown`. A null
  request cost is unavailable, never a zero.
- `partial` shows the known subtotal followed by `+`, including a priced-zero
  subtotal with a legacy gap. When all requests are classified, the caption
  counts missing prices, such as `1 unpriced`. Otherwise it says
  `Partly priced`. Exact values and breakdowns retain the qualification.
- Fully classified `known_zero` and `unmetered` retain a zero amount. The
  latter means `No billable usage`. Neither state says a model has no list
  price, and neither applies to an unclassified legacy remainder.
- Cost plots leave gaps for `unpriced` and `unknown`; empty, known-zero and
  unmetered buckets plot zero. Gaps never connect to adjacent priced intervals.
- Indeterminate principals sort last in either cost-sort direction and have
  no cost share. Shares use determinate subtotals only, including partial
  amounts. A table with no determinate amounts has no share total.
- Apply this contract to Overview, principal provider consumption and estimated
  API-key usage. Provider-reported organization figures keep their existing
  behavior and do not inherit local-rollup pricing classifications.
- In the request drawer, an explicit zero without category rows says `No cost`.
  A positive recorded total without categories keeps its Total row and says
  `Per-category cost not recorded`.

### Charts (Recharts)

`charts.tsx` exports the shared chrome; spread it into Recharts parts rather than restyling per chart.

- `CHART_GRID` (`vertical: false`, stroke `border`): 1px crisp horizontal gridlines only. `index.css` enforces the stroke and hides axis and tick lines everywhere.
- `CHART_AXIS`: no axis or tick lines, 12px sans tabular ticks in `text-faint`. About 4 x-ticks.
- `CHART_CURSOR`: a 1px `border-strong` hover rule.
- Tooltip: `bg-sub`, 1px `border-strong`, `rounded-md`, the overlay shadow, 12px sans; label `text-muted`, values `text`, tabular.
- **Quota history plots used**, the same figure every meter reads. The y axis is `0–100` with ticks at 0, 25, 50, 75 and 100, labeled `N%`; higher is closer to the limit. An OpenAI upstream with credit history adds a 96px **Credits** chart directly below it: a separate small multiple with its own whole-number axis and a `Coins` + `Credits` label, never a second axis on the quota plot. Its time axis and ticks come from the credit-history response's own interval, and a balance with no numeric neighbour keeps a 2px dot so a reading between gaps stays visible. The chart is omitted when no reading or carried step falls inside that interval. Credit balance freshness is judged on the server clock (`/latest` `now_unix_secs` advanced by time since receipt), never the browser's.
- Quota charts draw no threshold or severity lines; severity lives in the pace-relative ink of figures and fills, never on the plot. The upstream detail's Quota history marks window starts and resets instead: a `ReferenceLine` at each mark in that window's color at 50% opacity — a `4 6` dash for a start, `2 4` for a reset — labeled `5h reset` / `5h start` (windows share one label when their marks coincide); a coincident start and reset draw as the reset alone, and crowded labels alternate between above the plot and inside its top edge.
- Quota charts draw each window in its `getWindowColor` series with a 1.5px stroke. Live windows use `SeriesFillGradient`: the series color at 2× `--chart-fill-opacity` along the line fading to nothing at the baseline. Legacy (Sonnet, Opus) and Anthropic overage are strokes only. OpenAI credits never share a quota plot: the pool shows the balance as a legend row, and the upstream detail draws credit history as its own small chart. With more than three windows visible and none isolated, gradients drop to 1× strength. The Overview pool chart paints fills first and every stroke in a second pass, with fast-moving 5h on top. The tooltip shows one row per window in legend order.
- Legend: in the chart header row: a square window chip, a `text-muted` label and a tabular value, one entry per series; a series entry toggles isolating its window. Quota window legends are categorical — there is no threshold swatch.
- `Sparkline`: a 1.25px line over a flat fill at `--chart-fill-opacity` (neutral `text-muted` by default); an optional `secondary` series draws as a 1.5px dashed line without fill on its own scale (`SPARKLINE_SECONDARY_DASH` 3 2), always named by a caller legend. Null values in either series remain gaps. Renders nothing when every primary value is zero or null, except with `showZero` (the Overview Traffic tiles), which draws the flat zero line on the baseline. With no requests in the range, the cost, latency and error-rate tiles read `—` (value and hover) because those figures are undefined, not zero. Chart animation is off.

- Histograms: neutral bars with errors stacked in `danger`. No donuts: use a `StackedBar` plus a value table.
- A chart is one static image to assistive tech: pass an `ariaLabel` summary, or hide it when the surrounding element already names it.

### Audit table

The audit trail (`routes/audit.tsx`, a `FullPage` console capped at 90rem with 40px sides from `lg`, like `PageContainer` pages) lists admin API actions newest first in a card table. Time is `RelativeTime compact` (`5m ago`) with the absolute timestamp in a hover tooltip (`Hint`) and `title`. Columns (Time, Action, Target, Details, Actor, Request, Open) size to the table's own width by container query, so a collapsed rail counts: below `@4xl` (56rem) Action is the one flexible column, the change summary rides under it (line-clamped to 2), Details is hidden and the Request column is a right-aligned Status; from `@4xl` Action and Target are fixed, a line-clamped Details column appears, and the route joins the status in the Request column — Details and Request are the two flexible columns and split the rest evenly, with Details' full text in the cell `title` and the drawer; from `@7xl` (80rem) the fixed columns widen a step and the actor kind shows. A row click opens an `AuditEntryDrawer`. Below `md` the card drops its frame: one row per entry runs edge to edge between two `border-row` rules — the action and its time, then the target, then the change summary (line-clamped to 2), then actor · status.

### Settings

`routes/settings.tsx` shows no visible page header: the top bar names the page and the `PageHeader` h1 stays for assistive tech only, with no description. Sections: Localization, the configuration editor, configuration history, Data & backups; there is no Version card. The configuration editor's facts strip (`ConfigStatusFacts`) shows only the **Draft** facts — revision, validated revision, saved time and the config file path — because the editor fields below already show each running value.

### Forms

- `Field`: `text-label` sentence-case label in `text-muted` above the control (6px), `text-caption` hint in `text-faint` or error in `danger-text` below (4px). A required field shows a `danger-text` asterisk. Native `input`/`select`/`textarea` children get `required`, `aria-invalid` and `aria-describedby` automatically.
- Inputs: `INPUT_CLASS` (36px) or `INPUT_SM_CLASS` (32px): `rounded-sm`, `input-bg`, 1px `border-strong`, accent line on focus plus the 2px accent focus outline at 1px offset. Placeholder in `text-faint`.
- `Select` (`Select.tsx`) is the only select control; never a native `<select>`. `allLabel` adds the `''` "all" item for filter bars; otherwise `placeholder` shows until a value is chosen. Width comes from `className`; the popup matches the trigger and uses the overlay surface, with an `accent-text` check column reserved so labels never shift. Pass `aria-label` when no `Field` names it.
- Disclosure: a custom `<summary>` with `list-style: none` and a 12px rotating lucide chevron.
- `ToggleSwitch`: 36×20 switch over a native checkbox with an accessible name. Off is the meter track with a `border-strong` line and a muted knob; on is a solid accent track with an `accent-ink` knob. Disabled keeps the switch faint instead of accent: off draws a dashed `border-disabled` line over a transparent track, on keeps the same dashed line over the plain meter track — either way the knob is `text-disabled` and the label `text-disabled`. Label is `text-body-sm` sans. The default `card` variant is an in-card well (fill, no border); `compact` sits inline in a header row.
- `SegmentedControl`: at most 5 short options. Radiogroup with roving focus; 1px `border-strong` outline, selected segment is `panel-strong` fill with full ink. Segments are 40px tall below `md` (`h-10`) and 22 / 26px from `md`. Use it for every small exclusive choice (time presets, window toggles); do not hand-roll chip rows.
- `Tabs` (`Tabs.tsx`): underline tabs, 14/500, 36px row over a 1px line, a square 2px accent rule under the active item, one horizontally scrolling line with an edge fade. `mode="tabs"` is an ARIA tablist (pair panels with `tabPanelProps`); `mode="nav"` renders a labelled `<nav>` with `aria-current="page"`. No grids of bordered cells, no wrapping.

### Banners and notices

`Notice` has two variants:

- `variant="banner"`: the page-level incident line, at most one per page. `rounded-md`, a uniform 1px `tone/45` line (`border-subtle` for neutral tones), `tone/8` fill, 16px icon, one line: a 600-weight title plus a short summary, and at most one action on the right. Lists collapse into a sentence ("3 upstreams can't authenticate: isac-max, example-org, example-secondary-max").
- `variant="inline"` (default): a well inside a card, `tone/8` fill with no border, a 14px icon in the tone text color, body in `text-muted`.

- Status tones are `ok` (green traffic-success dot and text), `warn` (amber), `danger` (red), `neutral` (muted), and `live` (accent when used for a pending warm-up state). The admin connection and request-feed `Live` indicators use the green `ok` treatment, as does the success notice icon. `info` notice surfaces remain neutral; explicit status badges use the semantic status tones. The object that owns the problem shows the full notice; everywhere else shows a dot and a short phrase.
- An explicit HTTP status code reads `ok` for 2xx, `warn` for 4xx and `danger` for 500 and above; 1xx, 3xx and a missing code stay muted. This wire-code ink applies in the request detail, the audit list and drawer, and warm-up history. The request table's Status cell colors the request outcome instead, so a 200 that ended with an error code shows a danger `CircleAlert` in the table (HTTP 200 in its popover), and the request detail shows the green 200 beside the red outcome.

### Empty states

- `EmptyState` has no frame of its own. In a card it is one centered 13px `text-muted` line with `py-8`; with a description or action the title steps up to `text-title-card`.
- The containing card collapses to its content. Dashed borders are only for drop zones.
- Metrics with no traffic show `—`, not a fake-precise `0 ms` or `0.00%`. A quota with no reading shows `—` and an empty track, never `0% used`.

### Dialogs and drawers

- `Modal`: raised surface (`bg-sub`, 1px `border-strong`, overlay shadow, `rounded-md`), `text-title-section` title, `text-body-sm` muted description, body `p-4`, footer right-aligned.
- `ConfirmDialog`: `text-title-card` title, `text-body` muted description, `secondary` Cancel and `primary` confirm, or `danger-solid` when `destructive` (focus then lands on Cancel). While the confirmed action is pending, backdrop clicks, Escape and Cancel cannot close it.
- `Drawer`: right-hand sheet (`width="md" | "lg" | "xl"`) on the raised surface with a 1px `border-strong` left line, full width below `sm`, `text-title-section` title. It fades instead of sliding under reduced motion. Its body scrolls by default; `bodyScroll={false}` lets content own its scroll containers, as in the cache keepalive sessions sheet.

### Changes that affect the pool

- Enabling or disabling an upstream or principal opens a `ConfirmDialog` that names the object and states the impact before the mutation runs.
- Other reversible pool-affecting settings (router strategy, subscription preference, keepalive) apply immediately and show `undoToast`, whose Undo re-applies the previous value through the same mutation.
- Deletion keeps the destructive `ConfirmDialog`.

## 6. Motion & Interaction

### Timing

| Type | Duration | Usage |
|------|----------|-------|
| Micro | 150ms | Hover, focus, theme switch, rail label fade, dialog open (opacity + scale) |
| Standard | 200ms | Drawer slide, backdrop fade |
| Attention | 1–1.8s | Live-row flash (`flash-in`), text settle, skeleton shimmer |

### Rules

- Animate only color, opacity or transform. Width never animates: the rail width snaps and only its labels fade.
- Instruments are still. Meters and charts do not animate, and the live dot does not pulse; nothing loops except the skeleton shimmer while loading and the spinner of something in flight (a busy Button, an in-flight request row) and the pulse of an in-flight request row.
- Every interactive element shows focus only on keyboard focus: `focus-visible:outline-2 outline-accent` (offset per element), never `focus:` rings or `ring-*`. Disabled is the `control-disabled` utility (see Button), never an opacity dim, and a disabled `primary` Button renders as a disabled `secondary`. Anchors that must keep link semantics take `buttonClassName(variant, size)` for Button chrome.
- No emoji or Unicode glyphs as icons; use lucide at `strokeWidth={1.75}` or text-only labels.
- Honor `prefers-reduced-motion`: shimmer and live-row flashes become static, in-flight request spinners and row pulses stop, drawers fade instead of sliding, switches and the "More" sheet stop transitioning. Never use a global 0.01ms kill.
- Mobile (below `md`): request tables stack into three-line cards below a 42rem table width (phones and narrow split panes, while tablets in portrait or landscape render the full table), filter panels sit behind a "Filters (n)" disclosure, entity pages show the list or the detail, and quota comes before traffic KPIs.

## 7. Depth & Surface

| Level | Treatment | When |
|-------|-----------|------|
| Ground | `bg-bg` | The page, rail, top bar and tab bar |
| Flat section | No box: `text-title-section` title + content, separated from the next section by space | Groups of peers; page-level tables with their own frame |
| Card | `.glass` (`panel` fill + 1px `border`) + `rounded-md` | A self-contained object with its own header or actions |
| Well | `.well` (`overlay-3` fill, `rounded-sm`, no border) + `p-3` | A sub-group inside a card: an inline notice, a credit strip, toggle rows |
| Divider | 1px `border-row` (`divide-y divide-row`, `border-t border-row`) | Between rows, or between sub-sections inside a card |
| Overlay | `.glass-strong` (`bg-sub` + 1px `border-strong` + `shadow-overlay`) + `rounded-md` | Popovers, menus, select popups, tooltips, toasts. Dialogs and drawers use the same fill, line and shadow |

### Rules

- Everything is flat. Surfaces step up from the ground by fill and a 1px line, never by blur, glow, gradient or a drop shadow.
- Elevation is declared once: `shadow-overlay` (`0 8px 24px -12px` in the overlay-shadow color) and only on overlays.
- Separate sections with space, not borders. Page regions are not boxed unless they are a self-contained object.
- A bordered box never sits inside another bordered box. Inside a card, group with wells and dividers.
- No side-stripe borders to mark a card, row or list item as special or selected; use a leading dot, an icon, a badge, or the `selected` fill. The only colored edge is the 2px accent rule under the active tab.
- A simplified warmup card shows one status story, one action cluster and one drawer entry point; everything else is summarized or moved behind disclosure.

## 8. Time Controls & Bounded History

### Time UX Contract
- **Compact Controls**: Time ranges use a dense preset selector (`All time`, `1h`, `6h`, `24h`, `7d`, `Custom`) alongside optional `Since` and `Until` inputs.
- **Keepalive sheet range**: use `1h`, `6h`, `24h`, `7d`, `All time` in its horizon selector, without a repeated `Showing …` label. Its summary, list and selected detail use the same horizon.
- **Range changes keep the reader's place**: a range, preset or filter change is a search-only `navigate()` and passes `resetScroll: false` — the router runs with `scrollRestoration`, which otherwise snaps the page to the top on every navigation. Data keeps its previous response on screen until the new one lands (`keepPreviousData` is the query client default), so the region never collapses to skeletons under the reader.
- **Timezone Awareness**: Custom bounds use dashboard-styled `YYYY-MM-DD HH:mm` text inputs interpreted in the user's effective configured timezone (via `useTimezone()`), not blindly in the browser's local timezone. Each field pairs the validated text entry with a date-only `react-day-picker` calendar: a Base UI popover at desktop width and the existing Base UI Modal surface below 1024px. Picking a date preserves an existing time or supplies the bound's start/end-of-day default. Since resolves to the first second of its displayed minute; inclusive Until resolves to the final second.
- **Validation**: Invalid calendar values, nonexistent spring-forward times, and ambiguous fall-back times are deterministically distinguished with programmatically linked inline errors. URL bounds outside the JavaScript Date range or inverted Custom bounds are removed before rendering or querying.
- **Shared relative range:** Embedded charts and drawers use the shared `cclb.timeRange` selection, persisted across mounted consumers with a `7d` default. Logs and other URL-owned pages keep their own range state; Logs defaults independently to `All time`.
- **Warm-up status tones:** Warm-up uses `Healthy`/green for success, `Idle`/neutral for skipped work, `Degraded`/warning for transient failure, and `Down`/danger for permanent failure or reconnect-required credentials. The same semantic colors apply to the last-run summary, history counts, and outcome filters.

### Bounded History & Client Pagination
- **Request Rows & Client Pagination:** `useRequestEventsFeed` owns historical rows, SSE state, filtering, live flash, tail status (`tailStatus`, `statusLabel`, `statusColor`), live-failure and retry state, and `paged`-mode page snapshots. `RequestEventsFeed` presents that state as the table, the live-failure banner with retry, the history error notice and the `paged` controls; it renders no tail status. Each page places the tail status in its own heading: the Overview section subtitle, the detail panes' `DetailSection` action, and the Logs `PageHeader` with its Live tail toggle. `paged` (Logs) mounts 50 data rows per page with labeled Prev/Next controls. `infinite` (Overview and the entity-scoped feeds) retains at most 500 rows in a bounded scroll slot, reveals them 50 at a time as the end nears, and fetches an older cursor page only when every retained row is shown; live arrivals drop the oldest rows past the cap. SSE state is bounded separately at 500 finalized events, 500 partials, and up to 500 eviction tombstones. Table and row components retain `React.memo` optimization, and merged rows keep referential identity for unchanged events so live-tail updates do not re-render the whole page.
- **Filtering & Pagination Rules**: Filters apply to the retained events before paging or the visible slice is calculated. Any route or filter change resets the view to the newest rows — `paged` returns to page 1 and `infinite` to the leading `pageSize` slice — and clamps keep `paged` pages in bounds.
- **Status Classes**: Status filtering uses the backend's `status_class` contract (`2xx`, `3xx`, `4xx`, `5xx`) for recent history and live SSE, then applies the same class predicate to retained rows so stale live or placeholder data cannot leak across transitions.
- **Model Filter**: The Model input is case-insensitive and trims an optional leading `claude-`. It matches a model when the normalized id starts with the remaining text, or when a `claude-` model contains that text after its vendor prefix (`sonnet` matches `claude-sonnet-4-5` and `claude-3-5-sonnet-…`). Historical SQL, the live SSE fan-out and the retained-row filter use the same predicate. Typing is debounced so the URL, history query and SSE connection update only once input settles.
- **Kind Filter**: Logs lists `messages` (model traffic, `/v1/messages`) when the URL names no `event_kind` — the default kind is not an applied filter and stays out of the address bar. `event_kind=all` ("All kinds") is the explicit opt-out that lists every endpoint category, including keepalive renewal rows. The browser URL keeps `event_kind=all`; history, live, delta and histogram serializers send `source_kind=all` to the backend and never send `event_kind=all`. Any other kind filters to it and shows a Kind chip. The default kind filters history, the live SSE fan-out and the retained rows alike.
- **In-Progress Cost**: Once usage is observed for a priced model, partial rows and drawers show a token-derived `Estimated Cost`. This is display-only; authoritative final cost remains sourced from the termination-time `Priced` event used by billing and limit reconciliation.
- **Export Behavior**: The Export action includes all filtered retained rows, not just the current page.
- **Older History:** `paged` Next loads a cursor page from the current final row when local page snapshots and retained history are exhausted; `infinite` requests the same cursor page once every retained row is shown. Neither uses a backend infinite-scroll sentinel.
- **Pagination Controls**: `paged` feeds show accessible controls with labeled Prev and Next buttons and an `aria-live` region for screen readers; `infinite` feeds grow on scroll with no page controls.
- **Keepalive sheet pagination**: partial session lists show `X of Y sessions shown` and `Load more sessions`. A complete list has no count footer.
- **Backend Paging**: The exact 200, 200, 100 backend paging limits remain unchanged.
- **Live Tailing**: Tailing is automatically paused when a fixed custom time range is selected, and resumes based on user preference when returning to a relative preset or "All time".
