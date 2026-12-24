## Authentication comes first

An unauthenticated request gets nothing. Not a buffered body, not a JSON parse, not a routing decision, not a quota reservation, not a durable row. An unauthenticated caller must not be able to cost this process more than reading its headers and writing back a rejection. This is the one ordering rule in the request path that is never traded away for convenience.

The rule is enforced by the type system, not by review. `crates/cc-lb-engine/src/authn_rail.rs` defines `Authenticated`, a proof that authentication already succeeded. It has private fields and therefore no public constructor; `authenticate_first` is the only way to obtain one, and it takes headers only — there is no parameter through which a body could be passed. Every API that does work on a request's behalf takes `&Authenticated`, so violating the order is a compile error rather than a review comment.

Rules:
- Authenticate before touching the request body. Buffering, parsing, routing, upstream selection, signing, quota reservation, and durable writes all happen after authentication, never before.
- Obtain `Authenticated` from `authenticate_first` (or `Lifecycle::authenticate`, which wraps it). Never reconstruct, forge, transmute, or clone a proof into existence by another route.
- Keep `&Authenticated` on every function that consumes a request body or dispatches upstream. Removing that parameter to make code compile defeats the entire mechanism.
- Authentication *failure* is not "before authentication". It reached the credential check and was rejected, so it persists exactly one `request_events_v1` row. Only requests that never reach the check — 404 router fallback, 405, drain 503, pre-handler timeout — stay silent.
- The intentionally public endpoints are exactly `/healthz`, `/readyz`, `POST /v1/oauth/token`, `POST /anthropic/v1/oauth/token` (RFC 7523 federation exchange, ADR 0016), `/admin/health`, the two admin SPA asset routes, and the metrics listener. Adding to that list requires explicit user approval.
- Keep every admin route behind the `require_admin_auth` `route_layer` in `crates/cc-lb-admin/src/routes.rs`. Never register an admin route outside that layer.

Forbidden shortcuts:
- Dropping the `&Authenticated` parameter from a body-reading or dispatching function.
- Deleting, weakening, or `#[ignore]`-ing the compile-fail proofs in `crates/cc-lb-engine/tests/trybuild/authn_rail/`.
- Adding a public or `#[doc(hidden)]` constructor for `Authenticated` so a caller can skip authentication.
- Moving a body read, JSON parse, or upstream call above the authentication call "just to measure it" or "just for this one path".
- Registering a new unauthenticated route on the proxy or admin listener without explicit user approval.

## Observability stays off the proxy path

Monitoring exists to observe the proxy, so it must never slow the proxy down.

Rules:
- Instrumentation (Prometheus metrics, OTel spans and attributes, overhead measurement) must not add blocking work, extra body parsing, locks, or awaits to request handling. Record cheaply on the request path; aggregate and export off it.
- Choose metrics, spans, and span attributes from what people who deploy, operate, or use cc-lb need to know, not from what is easy to instrument in the code.

## SQLite Storage Backend

SQLite is now the default storage backend for local development and CI. The historical redb backend has been removed entirely.

Rules:
- Use SQLite for all local development and testing. It's the default backend, so you don't need to specify extra feature flags for standard builds.
- Keep SQLite database files on a local filesystem. Don't use NFS mounts or other network filesystems, as they don't support SQLite's locking mechanisms reliably.
- Ensure all new migrations and queries are compatible with SQLite's SQL dialect. For example, use `strftime('%s', 'now')` for Unix timestamps.
- Remember that SQLite enforces foreign keys per connection. The connection pool is tuned with `PRAGMA foreign_keys = ON`, WAL mode, and a busy timeout of 5 seconds.
- Don't attempt to configure multi-replica SQLite setups. We don't support Litestream or rqlite.
- Map complex types like arrays using JSON text columns. SQLite doesn't have native array types like Postgres.

## CI flake handling

A CI failure that turns green on retry is not a flake to be waved through. It is a real defect (race, ordering, resource contention, unmanaged shared state) that will eventually hit production. Investigate the failure in the same PR that revealed it.

Rules:
- Never re-run a failed CI job or workflow to force a green result. This covers the GitHub UI "Re-run failed jobs" button, `gh run rerun`, `gh workflow run`, restarting the workflow from a fresh commit with no fix, and every equivalent retry mechanism.
- When CI fails, reproduce locally with the exact CI invocation (features, env vars, database, runner-equivalent concurrency), find the root cause, apply a minimal fix, verify locally, and push the fix in the same PR that revealed the flake.
- If the failure does not reproduce on the first local run, escalate stress before concluding the test is stable: raise thread counts, toggle feature flags, run alongside sibling tests, shrink internal timeouts, or run under `--test-threads=1` to isolate. Do not stop at "not reproducible" without a concrete stress budget.
- Never `#[ignore]`, `#[should_panic]`, delete, or env-gate the failing test to bypass CI. That transfers the risk to production and destroys the signal.
- Never add `sleep`, `tokio::time::sleep`, retry loops, looser assertions, or wider error tolerances to mask timing. Repair the invariant, not the assertion.
- Distinguish infrastructure flake (runner image, sccache races, missing secrets, transient network to `sh.rustup.rs` or crates.io) from test flake. Infrastructure flakes require a workflow, runner-image, or action-level fix and must be surfaced as an issue or CI PR — not silently retried.
- Every flake fix commit body must contain the root cause, the applied fix, and local reproduction proof (e.g. `Verified 20/20 passing runs on <sqlite|postgres|both>`).
- If a session cannot reach the root cause, stop and escalate to a follow-up issue with the failing job URL and observed symptoms. Do not land a band-aid.
- Never add production API (public methods, exported types, enum variants) whose only immediate consumer is a test synchronization or observation hook. Exposing a public `flush`/completion primitive on a production type solely so a test can wait deterministically is flake masking; use a test-scoped observer or wrapper instead.
- Before asserting on admin, scheduler, token-refresh, price-catalog, or request-event state after an action, check `docs/consistency-contract.md` for the documented boundary. Assert synchronously only what it guarantees at response time, and wait on the test-scoped seam it names for the rest.

## JSON library policy

Hot-path JSON *parsing* uses `sonic-rs` (`from_slice`, `from_str`). Everything else — the `Value` AST, `serde_json::Map`, the `json!` macro, `to_vec`/`to_string` serialization — stays on `serde_json`. See `docs/adr/0002-json-library-strategy.md` for the full rationale and the list of migrated sites.

Rules:
- Never swap `serde_json::to_vec` / `to_string` / `to_writer` for the `sonic_rs` equivalents on any path that feeds a hash, cache key, or bytes-on-the-wire comparison. `serde_json` (without `preserve_order`) emits sorted keys; `sonic_rs::Object` is insertion-ordered. Swapping silently changes every cache-affinity routing hash at deploy time. The concrete example lives in `crates/cc-lb-routing-eval/src/prompt_cache_simulator.rs`: `SerializationScratch::serialize` (`serde_json::to_writer`) produces the bytes consumed by `block_digest` and `serialized_prefix`, which derive every v5 prefix key.
- Never migrate parse sites in structs that use `#[serde(flatten)]`. `sonic-rs` rejects them at runtime (upstream issue #114).
- Storage adapters (`cc-lb-storage-sqlite`, `cc-lb-storage-postgres`), config (`cc-lb-config`, `schemars`), and `cc-lb-plugin-wire` metadata JSON MUST stay on `serde_json`. Framework-forced.
- When new hot-path JSON parsing is added (per-request, per-SSE-event), use `sonic_rs::from_slice` / `sonic_rs::from_str`.
- Cache the parsed `Value` at the request boundary and thread it as `Option<&Value>` to helpers instead of re-parsing the same `Bytes`. `RequestBodyView` (`crates/cc-lb-engine/src/lifecycle/types.rs`) in `lifecycle.rs::handle` is the reference pattern; the handler parses once and reuses across `request_cache_metadata_from_value_with_analysis_for_capability`, `extract_model`, and `reserve_limit` / `LimitRequest::from_value`.

Forbidden shortcuts:
- Clicking "Re-run failed jobs" in the GitHub UI.
- `gh run rerun` or `gh workflow run` as a substitute for a code fix.
- `#[ignore]`, `#[should_panic]`, or conditional-cfg deletion of the failing test.
- `sleep`, retry loops, or weakened assertions to hide a race.
- Silently removing, moving, or renaming the failing test to bypass CI matching.
- Adding a public `flush`/`persist_now`/completion/notification method on a production type whose only immediate consumer is a test — that is masking the missing test seam by contaminating the production API surface.

## Deployment-independent design

cc-lb is open source and runs in environments we never see.

Rules:
- Do not derive formulas, thresholds, forecasts, or defaults from one deployment's traffic history, including the owner's. Find a general model, and use observed deployment data only to validate it.
## Client fidelity and cost priority

Client and provider contract fidelity, prompt-cache behavior, and client-visible cost take priority over maximizing cross-upstream load balancing or failover.

Rules:
- Never strip, rewrite, or reject a provider operation only to preserve cross-upstream routing. If a client uses provider-owned continuation, tool, cache, file, container, interaction, or session state, preserve the request semantics.
- Prefer upstream affinity or pinning to the credential, project, workspace, account, or connection that owns the state. Disable failover for the affected request or session when moving it would make the client request invalid, lose a cache, repeat work, or change the billed behavior.
- Reject only when no safe owner can be selected or the provider explicitly rejects the request; never silently fail over across an ownership boundary.
- Treat opaque continuation and reasoning fields according to measured provider behavior. Do not classify a field as disposable merely because it is inconvenient for routing.
- Apply this policy across every provider, CLI, plugin, cache, scheduler, telemetry, and admin surface. Provider-specific exceptions require evidence, not assumptions.
- Base compatibility decisions on real coding-agent executions of the supported clients through cc-lb, including repository inspection, tool calls and results, continuation, streaming, cache-affecting requests, and failure or failover behavior. A single chat, a health check, or a provider documentation example is insufficient.
- Before changing a compatibility boundary, capture the client-shaped request and response, selected upstream, affinity decision, cache/cost effect, and client-visible result in an isolated local E2E scenario. Preserve the scenario as an automated regression test or documented manual test when automation cannot reproduce it.

## Public surface parity

Code, repository documentation, the documentation site, and registry listings MUST describe the same shipped behavior. A mismatch is a defect and MUST block the pull request until it is corrected.

Use `positioning.yml` as the source of truth for public identity, category, description, topics, homepage, license, and public claims. Use the API schema, generated references, and release metadata as the source of truth for technical contracts and versions. Before merging a public-surface change, update every affected surface and run the repository's documentation, site, CI, and parity checks. The pull request template records the commands and results.

## Changelog

The root `CHANGELOG.md` is how operators, API clients, and plugin authors decide whether and how to upgrade. The release pull request cannot add entries, so an entry that does not land with its change is lost.

Rules:
- When a change affects what people who deploy, operate, or call cc-lb can observe, write its entry under `## [Unreleased]` in the same pull request. This includes behavior, configuration, API and wire contracts, admin UI, metrics, defaults, and performance they would notice. Decide by effect, not by which files changed; refactors, tests, CI, and internal docs usually need nothing.
- Write for the reader deciding whether to upgrade: what changed, who is affected, and what they must do. Leave out work logs, internal type and file names, and how the fix was found.
- Put changes that break an existing contract under `### Breaking`, with the migration step. Put one-time upgrade actions under `### Upgrade notes`.
- If a feature has not been released yet, fold later fixes and changes into its existing entry rather than adding a `Fixed` item for a bug no release ever had.
- When unsure whether a change is user-visible, write the entry.

## Admin web product and design docs

The admin web has two canonical governing documents under `web/`: `web/PRODUCT.md` (`## Product Principles` and route inventory) and `web/DESIGN.md` (visual tokens, components, and `## Route Contracts`). Never duplicate these rules into `CLAUDE.md` (`@AGENTS.md` only) or other harness files.

Rules:
- Read `web/PRODUCT.md` and the relevant sections of `web/DESIGN.md` before changing anything under `web/`, and update them in the same change whenever routes, navigation, tokens, or UI contracts change.
- Keep UIs exception-first and quiet: omit redundant subtitles, default-state repetition (`Active`, `Any model`), and `rev N` tokens in lists; move explanations to `<HelpIcon>` / `<Hint>`; prefer inline edits over modals.
- Recomposition follows subtraction: never leave orphan controls or blank voids after deleting headings or banners; check `1440px` and `390px`.
- Enforce structural and token primitives: use `Section.titleAddon` / `DetailSection.headerAction` (never buttons inside headings), semantic theme tokens (no raw Tailwind palette colors or hex literals), `<Select>`, `ToggleSwitch`, `control-disabled`, `focus-visible:outline`, and `PageHeading` for `<h1>`.
- Verify every `web/` edit with `cd web && bun run --shell=bun check:ui && bun run --shell=bun lint && bun run --shell=bun typecheck`.
