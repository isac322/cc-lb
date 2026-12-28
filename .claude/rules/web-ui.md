---
paths:
  - "web/**"
---

# Admin Web Governance (Path-Scoped)

Before modifying any file under `web/`:

1. Read `web/PRODUCT.md` (UX principles and route map) and the matching sections of `web/DESIGN.md` (tokens, component contracts, and the target route contract in `## Route Contracts`).
2. Enforce these non-negotiable invariants:
   - **Exception-first & quiet defaults:** omit redundant subtitles, repeated healthy/default labels (`Active`, `Any model`), and internal `rev N` metadata; put secondary explanations in `<HelpIcon>` / `<Hint>`.
   - **Subtraction requires recomposition:** never leave orphan controls or dead whitespace after removing titles/banners; re-anchor controls to the region they scope and check `1440px` + `390px`.
   - **Header & control anatomy:** keep `titleAddon` (`HelpIcon`, `StatusBadge`, `FeedLiveStatus`) as a sibling outside `<h2>`/`<h3>` (never nest `<button>` inside headings); put collapsible actions outside `<summary>` (`headerAction`).
   - **Closed page frames (`FR1`–`N1`):** every route MUST render one of `DocumentFrame`, `ConsoleFrame`, or `SplitFrame` (`src/components/ui/PageFrame.tsx`) and declare its kind in `web/DESIGN.md` `frames:` frontmatter; never write raw `h-shell`/`max-w-[90rem]` page shells or wrap `PageHeader` in an in-flow `<div>`.
   - **Dialog & wizard stability (`D1`–`D6`):** use `Modal`/`ConfirmDialog` (`primitives.tsx`) centered via `BaseDialog.Viewport` (no `top-1/2 -translate-y-1/2`), fixed `size` (`sm`/`md`/`lg`), `layout="wizard"` for multi-step flows (no header/footer jump, reset `scrollTop` on step change), and zero layout-property/`interpolate-size` transitions.
   - **Token & primitive discipline:** use semantic theme tokens (no raw Tailwind palette colors or hex literals), `<Select>`, `ToggleSwitch`, `control-disabled`, `focus-visible:outline`, and `PageHeading` for `<h1>`.
   - **Inline before modal & mode-aware validation:** prefer inline editing for single-value overrides; validate URLs/inputs per active protocol mode.
3. Verify locally before committing:
   `cd web && bun run --shell=bun check:ui && bun run --shell=bun lint && bun run --shell=bun typecheck`
