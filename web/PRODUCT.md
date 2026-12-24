# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Users

Two audiences share one admin-first console without splitting the product into separate apps or modes:

- **Pool operators** who watch quota health, manage upstreams, principals, plugins, federation rules, and startup config across handoffs—state and recent changes must be legible to someone who did not make them.
- **Workstation developers** onboarding local coding agents and SDKs through `/connect`, using either short-lived federated tokens or static proxy keys issued by operators.

## Product Purpose

cc-lb is a self-hosted reverse proxy and load balancer for pooling API-key and subscription credentials across Anthropic, OpenAI (including Codex), Gemini (including Vertex), xAI, and Muse (Meta). See `../PRODUCT.md` and `../positioning.yml` for the authoritative provider capability matrix and native protocol boundaries.

The embedded admin web is where operators verify pool health, inspect quota movement and cache efficiency, configure routing/federation/plugins, and onboard clients cleanly. Success means an operator can tell within seconds whether anything is degraded or nearing a limit, who is consuming quota, and whether subscription capacity is being spent efficiently.

## Operating Context

- Primary operator jobs, in priority order:
  1. Quota and usage monitoring: provider subscription windows (`5h`, `7d`, `7d_fable`, `1mo`), pool quota, credits, and per-upstream / per-principal consumption.
  2. Configuration management: upstreams, principals and their proxy keys, client onboarding (`/connect`), federation (`/federation`), plugins, admin access, and startup settings.
  3. Cost optimization: pace-relative subscription urgency, prompt-cache efficiency, and cache keepalive.
  4. Provider limits: a Muse Code subscription serves Muse Code requests only. Say so where operators connect it, and point other clients to a Muse API key.
- Incident diagnosis through live request logs and audit trails supports the jobs above. Operators can filter by harness, follow logical sessions by color, and inspect the original thread and client details in the request drawer.
- Desktop (`1440px`), tablet (`768px`), and mobile (`390px`) are first-class; mobile status checking shows the same truth in a stacked layout (desktop-only setup stays centered in `/connect`, not mobile bottom tabs).
- Routes:
  - `/` (Overview)
  - `/providers/$provider` (Provider overview)
  - `/upstreams`
  - `/principals`
  - `/connect`
  - `/federation`
  - `/logs`
  - `/audit`
  - `/plugins`
  - `/access`
  - `/settings`
- Configured auth providers verify admin identities. Access shows enrolled identities, role assignments, pending role updates, and the fleet's authorization mode. The server enforces the policy; Audit records who changed it.
- Operators can inspect pool usage at any minute in the selected range. Use the last recorded percentage while collection is healthy. Leave gaps when observation stops or a provider withdraws a window.

## Capabilities and Constraints

- Served as an embedded SPA by the Rust admin listener; the admin SPA asset routes, `/healthz`, `/readyz`, `POST /v1/oauth/token`, `POST /anthropic/v1/oauth/token`, `/admin/health`, and the separate Prometheus metrics listener are the only intentionally unauthenticated endpoints (see `../AGENTS.md`).
- Stack: React 19, TanStack Router and Query, Tailwind CSS 4, Vercel UI SDK, Recharts, Hanken Grotesk / Geist Mono.
- OpenAI decides whether to redeem a selected Codex reset credit. Show quota and expiry to inform the operator without requiring a usage threshold or a current quota reading. Distinguish a confirmed rejection from an uncertain result, and never resubmit a claim automatically.
- For workload identity (WIF), distinguish a current billing stop from a past rejection. Show the provider-specific remedy and whether automatic checks can run. Verifying an identity exchange does not verify that billing has recovered.
- Audio tokens are part of the input and output counts, never an addition to them. Show them only when the provider reports them, and keep an unknown cost distinct from a free request.
- A `global` Vertex upstream uses `us` and `eu` by itself for models that `global` does not serve. Any other location is a deliberate choice, so its fallback locations are opt-in. Say so where operators edit the list, and never prefill locations.
- Terminology to keep: upstream, principal, proxy key (never "API key" for downstream client credentials), pool, window (`5h`, `7d`, `7d_fable`, `1mo`), plugin chain, router / shape slots, warm-up, keepalive, federation, workload identity (WIF).

## Evidence on Hand

- Visual system, component contracts, and per-route behavioral invariants: `DESIGN.md` in this directory.
- Mechanical UI/doc/parity guard: `../scripts/check-web-ui.mjs` (`bun run check:ui`).
- Prior QA evidence lives outside the public record; do not fabricate metrics or testimonials.

## Product Principles

1. **Usage over time first:** how quota moved and whether it will hit a limit before reset matter more than a single snapshot. Quota is always expressed as `N% used`, matching provider screens without conversion.
2. **Legible to the next operator:** state, ownership, and recent changes remain clear without context from whoever made them.
3. **Calm under pressure:** dense and scannable; status colors carry meaning, never decoration, and chrome stays proportional to importance — secondary navigation and controls never compete with or displace primary content.
4. **Safe configuration:** destructive or pool-affecting changes are explicit, reversible where possible (immediate apply + Undo toast), and confirmed (`ConfirmDialog`).
5. **Same truth on every screen size:** mobile rearranges content structurally (`390px`, `768px`, `1440px`) rather than dropping facts or clipping tables.
6. **Any fleet size:** short lists stay quiet (toolbars appear only from 8 items); long lists support search, filter, sort, and keyboard navigation without pushing detail off screen.
7. **Common path first, custom path on demand:** forms lead with the default path and move rare overrides into collapsed disclosures—while detail and settings views still show effective defaults clearly (e.g. provider default with a quiet `Change`).
8. **One intent, one path:** entry points may appear in multiple places (header, empty state, `⌘K`), but every affordance starting the same job converges on one full flow instead of shallow forks.
9. **Limited, never silent:** show the current mode and a short next step when access is restricted. Keep navigation available, and distinguish permission denial from empty data or a service error.
10. **Zero clutter & on-demand disclosure:** never print self-evident subtitles, repeated default states (`Active`, `Any model`, `No limits`, `Inherited from server`), internal `rev N` tokens in table/list rows, or standing explanatory prose. Keep real operational state, nudges, errors, and destructive confirmations visible; move explanations into `<HelpIcon>` or `<Hint>` popovers.
11. **Subtraction requires recomposition:** removing headings, subtitles, or banners is incomplete if it leaves orphan controls or dead whitespace. Re-anchor remaining controls to the container they scope and re-verify both `1440px` and `390px`.
12. **Exception-first banners:** never stack multiple banners or render info/success/warning chrome on pristine, healthy views. Reserve top banners for real errors, conflicts, or restart-required drift; place routine metadata in compact inline status strips and operational-risk caveats in `<HelpIcon tone="warn">` until edited.
13. **Inline edit before modal; mode-aware validation:** edit single-value overrides (`Proxy origin`, `Allowed upstreams`) inline rather than opening a modal or extra section, and validate inputs per active protocol contract (e.g., Static keys allow plain HTTP LAN hosts; `cc-lb-auth` Federation requires HTTPS, loopback HTTP, or HTTP to a Kubernetes Service name).
14. **No restating visible data:** reject summary or triage cards that merely repeat fields already visible on the same screen or drawer.
15. **Setup yields to daily operations:** one-time or occasional onboarding and bootstrap workflows stay separate from recurring operational views. An empty surface may lead with setup, but once configured, setup moves to its own route, tab, or on-demand flow so daily operators never scroll past setup scaffolding to inspect or change live state.
