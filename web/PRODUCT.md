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

The embedded admin web is where operators verify pool health, inspect quota movement and cache efficiency, configure routing/federation/plugins, and onboard clients cleanly. Success means an operator can tell within seconds whether the pool will keep serving, whether capacity is wasted, and who is using it; and that a person can connect their own tool with one copy.

## Operating Context

- Why each page is opened, in the owner's words:
  1. Pool usage (`/`, `/providers/$provider`): will it run out before the reset, is a subscription underused, buy or drop accounts, shift work to another provider, when and why usage spiked.
  2. `/upstreams`: add accounts and change settings; on one upstream, first its limits and requests, with what is set up one tab away.
  3. `/principals`: see cost and keepalive, then set policy (models, upstreams, caps).
  4. `/logs`: watch what flows, live.
  5. `/connect`: a person who is not an admin adds cc-lb to their own tool, fast.
  6. `/federation`: get sign-in working with the least input, by a prompt for their own coding agent.
  7. Provider limits: a Muse Code subscription serves Muse Code requests only. Say so where operators connect it, and point other clients to a Muse API key.
- Incident diagnosis through logs and audit supports these jobs. Operators can filter by harness, follow a session with its subagents, and open the thread and client details of one request.
- Desktop (`1440px`), tablet (`768px`), and mobile (`390px`) are first-class; phones show the same facts in a stacked layout.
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

1. **Usage over time first:** how quota moved and whether it will hit a limit before its reset matters more than a snapshot. All windows of a pool stand together in one chart. Quota is always `N% used`, as on the providers' own pages.
2. **Tokens and cost without a click:** whoever opens a page about use sees tokens, their composition and cost on arrival.
3. **No needless sentences:** pages speak through labels, values, states and actions. Text stays only where its loss would cause a wrong or irreversible action, lost access or money, or a misread number. Do not move the rest into help icons.
4. **Told once, calmly:** a fault has one short state where it is listed and one full account where it is fixed. Red is for what does not serve now, amber for what will stop soon.
5. **Same truth everywhere:** pools count only upstreams that serve, one value has one source, and an unknown value is never shown as zero.
6. **Same facts on every screen size:** `390px`, `768px` and `1440px` rearrange content; they never drop or clip it.
7. **Legible to the next operator:** state, ownership and recent changes are clear without asking whoever made them.
8. **Common path first:** the default way needs the least input; rare choices stay closed but reachable. Nothing that existed becomes unreachable when it moves, and old links keep working.
9. **Safe changes:** what stops, what cannot be restored and the safer alternative are said before a risky action. Changes that can be put back apply at once with Undo.
10. **One intent, one path:** the header, an empty state and `⌘K` may all start a job, but it is the same flow.
11. **Limited, never silent:** a role that cannot see or do something is told so, apart from an empty result or a failure, and the page keeps its place in the menu.
12. **Any fleet size:** short lists stay quiet, long lists get search, filter, sort and keyboard access without pushing the detail away.
13. **Setup yields to daily work:** first steps show while nothing is configured and then disappear.
14. **Removing needs recomposing:** after cutting text or a section, close the gap and check `390px` and `1440px` again.
