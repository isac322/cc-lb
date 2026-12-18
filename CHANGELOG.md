# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added
- Federation rules accept `match_claims.audiences_any` to restrict a rule to one or more audiences already trusted by its issuer. Upgrade all proxy and admin replicas before creating or editing rules that use it. Older replicas ignore the restriction, and older admin replicas can drop it on `PATCH`. Before downgrading, disable affected rules or replace their audience filters with restrictions the older version supports.
- The Helm chart accepts `extraInitContainers` and `extraContainers`, rendered as-is into the pod's `initContainers` and after the `cc-lb` container. Native sidecars (`restartPolicy: Always`, Kubernetes 1.29+) such as the Cloud SQL Auth Proxy are supported. Both default to empty, so existing renders are unchanged. ([#1468](https://github.com/isac322/cc-lb/issues/1468))
- Gemini OAuth model-list routes now use project-scoped `FetchAvailableModels` and expose observed native catalog fields. Per-upstream quota reads retain separate timestamped `raw_summary` and `raw_fallback` provider snapshots, fenced to the current credential binding and OAuth profile. ([#1310](https://github.com/isac322/cc-lb/issues/1310))
- `GET /admin/v1/subscription-quotas/latest` now includes optional `period_unknown_meters` for Gemini OAuth upstreams when provider buckets omit period labels. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- Codex credit observations now retain raw decimal balances and field-specific freshness across response headers, usage API polls, and Responses WebSocket `codex.rate_limits` frames. The admin API exposes per-upstream and OpenAI pool balance history, while the web UI shows a compact integer balance with a small history graph and overlays absolute credit history on the existing quota chart.
- Request events may include nullable `included_estimated` or `credits_estimated` funding evidence when a complete, request-matched main-limit response supports it. Ambiguous or connection-only observations remain null.
- API-key access now includes bounded OpenAI and Gemini native checks with strict create/update validation, while preserving Anthropic behavior. A separate encrypted OpenAI organization-admin credential enables project listing and project-scoped text-generation usage and cost reporting. Gemini shows project-scoped estimates from cc-lb traffic and explicitly marks organization reporting as not applicable. ([#1129](https://github.com/isac322/cc-lb/issues/1129))
- Added API-key-only OpenAI Realtime (`/openai/v1/realtime`) and Gemini Live (`/gemini/ws/...`) WebSocket tunnels. Each connection authenticates before upgrade, selects and pins one provider upstream, relays frames without rewriting them, scrubs downstream API-key query parameters, and records reported frame usage with connection status and duration.
- Added API-key-only Gemini `POST /gemini/v1beta/cachedContents` creation for explicit-caching Gemini 2.5 and Gemini 3 family models with unchanged body forwarding and upstream binding for canonical `cachedContents/<id>` responses; later generation and count-token references remain owner-pinned, and other cachedContents operations stay unsupported, with actual credential, base URL, or project/access changes invalidating bindings and stale create responses unable to rebind them. ([#1168](https://github.com/isac322/cc-lb/issues/1168))
- Admin request-event filters now accept `event_kind=messages,openai_responses` or repeated `event_kind=messages&event_kind=openai_responses` query keys across recent, histogram, delta, and SSE endpoints. Unknown or empty entries return `400 {"error":"invalid_event_kind"}`.

- Provider-prefixed proxy endpoints now cover Anthropic model catalogs and legacy completions; OpenAI chat/text completions, embeddings, moderation, audio, images, model catalogs, Responses compaction/token counting, and Codex auxiliary calls; and Gemini embeddings, prediction, model catalogs, and OpenAI-compatible operations. Credential eligibility is operation-specific: API-key-only operations never select subscription upstreams. Scoped account-bound operations return provider-shaped `404 operation_not_supported` errors. Multipart audio/image requests use the files body cap, and request events classify the new endpoint families.
- Provider-qualified Wasm plugin hooks now expose upstream credential identity and subscription quota samples; Gemini Code Assist plugins may optionally edit the final native envelope while host validation preserves the OAuth Code Assist origin.
- Gemini OAuth upstreams on the Antigravity profile now warm the Claude and GPT-OSS quota group (`third_party_5h`, `third_party_7d`) as a separate `third_party` lane. The lane has its own schedule, weekly-exhaustion skip, and attempt history, so an exhausted Gemini week no longer blocks Claude/GPT-OSS warm-up and the reverse. Gemini CLI grants have no Claude/GPT-OSS quota and are skipped.
- Added `[warmup].gemini_third_party_model` (default `claude-sonnet-5-5-low`) for the third-party lane request. The value must start with `claude-` or `gpt-oss-`; other values fail at config load.
- The admin upstream warm-up card shows each Gemini model group on its own row with its next run, last run, and an account-not-reporting state. **Fire now** asks which model group to warm, and the history drawer can filter by model group. Anthropic and OpenAI cards are unchanged.

- OpenAI OAuth upstreams now serve public Responses and Chat Completions through translation, model/image/compaction/input-token conversion, WebSocket lane emulation, realtime forwarding, and optional subscription transcription; Codex-shaped requests remain unchanged. ([#1355](https://github.com/isac322/cc-lb/issues/1355))

### Changed
- PostgreSQL provider request lists now look up unrouted events by kind. On upgrade, cc-lb builds the partial index concurrently so event inserts can continue. Startup verifies the index before recording migration `0198` and recovers interrupted builds on the next attempt. For large tables, allow enough startup time for two scans or pre-create the index with `CREATE INDEX CONCURRENTLY` using the definition in `0198_request_events_unrouted_kind_order.sql`.
- Automatic federation rule selection now picks the single most specific match and denies ambiguous requests instead of picking by rule name. Make overlapping rules strictly nested or disjoint, or send `federation_rule_id` with token exchange.
- Public operations requiring provider-owned state or lacking a subscription equivalent route to eligible `openai_api_key` upstreams without guessing ownership. Added the restart-only `[openai_oauth_compat]` policy, per-principal `openai_oauth_compat` override, and `openai_public_api.realtime_origin`. ([#1355](https://github.com/isac322/cc-lb/issues/1355))
- `cc-lb-auth` now works directly inside Kubernetes and GKE workloads. It follows symlinks when reading `config.toml` and `assertion_file`, so projected ServiceAccount token, ConfigMap, and Secret mounts work without an `assertion_command` wrapper. The targets must still be regular files within the size limits, `assertion_file` symlinks must resolve inside the directory that contains the configured path (on Unix they must also be relative and are resolved race-free), and the config may be owned by the current user or root but must not be group- or world-writable. The token cache still refuses symlinks; the `file-0600` keyring still refuses a symlinked secret file on read and delete, and writes replace the entry without following it. With `allow_insecure_http = true`, `proxy_url` and `token_endpoint` also accept plain `http://` to Kubernetes Service DNS names (`<service>.<namespace>.svc[.cluster.local]`); OIDC endpoints stay loopback-only. The admin web treats GKE ServiceAccount issuers as workload-token issuers.

### Removed
- Removed the `memories/trace_summarize` OAuth route mapping. ([#1355](https://github.com/isac322/cc-lb/issues/1355))
### Breaking

- Plugin exports are now provider-specific: filter modules use `cc_lb_filter_{anthropic,openai,gemini}`, and shape modules use the corresponding provider-qualified shape and response-transform exports. Legacy unqualified exports, including `cc_lb_filter`, are Anthropic-only. Non-Anthropic legacy filters must add provider-qualified exports to keep handling OpenAI or Gemini traffic.
- `GET /admin/v1/upstreams/{id}/warmup` now returns `upstream_id`, `dialect_plugin`, and a `lanes` array. Each lane entry has `lane`, `eligible`, `ineligible_reason`, `target_windows`, `next_scheduled_at_unix_secs`, `last_attempt`, and `recent_attempts`. The top-level `last_attempt`, `recent_attempts`, and `next_scheduled_at_unix_secs` fields moved into the lane entries, and `recent_summary_7d` is removed. Warm-up attempt records gain a `lane` field (older rows read as `primary`), `GET .../warmup/attempts` accepts `?lane=`, and `POST .../warmup/fire-now` accepts `?lane=` (default `primary`; `400 warmup_lane_unsupported` for a lane the upstream kind lacks). Attempts can now be skipped with the new reason `quota_group_unavailable`. Update API clients that read the warm-up summary.
- Upgrade note: on first deploy, each Antigravity upstream gets an immediate third-party warm-up, which starts its Claude/GPT-OSS quota windows. During rolling deploys, older replicas ignore `lane`: a claimed `third_party` job warms Gemini and schedules a primary successor. The new watchdog re-seeds the third-party job on its next tick, so repeated claims by older replicas can keep warming Gemini without warming Claude/GPT-OSS. Finish the rollout quickly, or set `warmup_enabled=false` on Gemini OAuth upstreams during the rollout and re-enable it afterward.

### Changed

- Gemini OAuth operations, including `loadCodeAssist`, now honor an explicit upstream base URL and preserve custom prefixes while normalizing root, version, and known-action paths. Operation-specific defaults and profile-configured userinfo endpoints remain unchanged. ([#1306](https://github.com/isac322/cc-lb/issues/1306))
- Clarified the current-mode Codex 0.169.0 and agy 1.5.9 client acceptance boundary, separating shipped route and credential support from per-feature client evidence, vendor services, remote sessions, and local microphone access. Existing supported proxy contracts are unchanged. ([#1318](https://github.com/isac322/cc-lb/issues/1318))
- `/api/oauth/usage` now omits all-absent Anthropic secondary windows (`seven_day_sonnet`, `seven_day_opus`, `limits`). ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- The all-provider Overview Upstreams table now uses shared `5h` and `7d` columns. Each row maps its own windows into those columns: Anthropic shows `All models` and `Fable` as separate 7d readings, and Gemini shows `Gemini models` and `Claude & GPT-OSS` as separate readings in the same order in both columns. Readings are never summed or averaged. Provider Overview pages keep their per-provider columns. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- When a Gemini model group reports one window but not the other (for example, a weekly reading with no five-hour bucket), the Upstreams drawer, upstream list, pool cards, and Overview keep the missing window visible as `Not reported` or `No reading`, without a meter, number, pace mark, or reset time. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- Overview Upstreams tables now mark a stale reading with `Stale · <age>` and drop its pace mark and reset time. The Upstreams drawer, upstream list, and Overview tables also treat a Gemini reading as stale when a newer poll reported its model group without that window, instead of showing the older number as current, and Gemini pool cards note how many accounts have such a reading. ([#1279](https://github.com/isac322/cc-lb/issues/1279))

- Coupon confirmations show each allowance's expected change and reset-time behavior, with relative expiry and separate activity history. Overview's Upstreams table shows each upstream's remaining coupons in content-sized controls, and active confirmations survive live table reordering.
- Coupon confirmations add nonblocking guidance about current usage, natural resets, coupon expiry and uncertain benefits. Empty or unavailable coupon inventory opens recorded reset activity directly, while positive inventory remains inspectable even when redemption is blocked.
- After a confirmed limit reset, the admin request now awaits an immediate upstream usage read, a quota transaction fenced by the OAuth generation and reset epoch, and local routing-cache publication. Cache request ordering prevents delayed older polls from overwriting newer publication; peer caches still converge asynchronously. The response reports quota-refresh failure separately from the reset outcome, without repeating redemption or assuming zero usage. OpenAI coupon inventory is independent of usage observations and routing-window support; inventory or ordinary usage credits alone never count as a refreshed affected main quota. No schema or migration is added.
- Reset activity records each upstream's consumption and quota-refresh outcomes. Legacy entries without a recorded result remain unknown.
- OpenAI decides whether to redeem a selected, available Codex reset credit. The admin web and API no longer block on low, missing, or stale usage. The optional `manual_redemption` snapshot now contains only `windows`. Definite HTTP `4xx` rejections from OpenAI consumption return `422 provider_rejected` with the provider status and an optional safe reason; uncertain outcomes are never retried automatically.

- Lowered the default cache keep-alive `max_refreshes_per_session` from `12` to `4`. Explicitly configured caps are unchanged.
- The cache keep-alive sessions sheet now scrolls its list and detail independently, keeps controls and the desktop detail header visible, and uses a compact Net / Saved / Spent summary with clearer status badges. Renewal details open from timeline pulses instead of a duplicate table; sessions without a timeline keep their renewal list.
- Cache keep-alive session reasons now explain why renewals ended without a cancellation prefix; legacy rows without a cause use “Renewals ended”.
- Router Basic now exposes “Prefer subscription upstreams” for allowed Anthropic, OpenAI, and Gemini OAuth upstreams in the selected provider scope. The shortcut describes subscription selection, hides for API-key-only scopes, and keeps one principal-wide chain editable in Advanced. ([#1235](https://github.com/isac322/cc-lb/issues/1235))
- Admin detail lookups now use `GET /admin/v1/principals/{principal_id}/cache-keepalive/detail?id=<encoded ID>` and `GET /admin/v1/events/detail?id=<encoded ID>`. The old per-ID path routes are removed; migrate direct scripts and API clients using `URLSearchParams` or an equivalent query encoder, passing the original ID without pre-encoding it. Composite IDs, authentication, principal scoping, and response shapes are unchanged. Event-detail audit entries now use the static `/admin/v1/events/detail` route and retain the original ID in `payload.event_id`. ([#1052](https://github.com/isac322/cc-lb/issues/1052))
- Anthropic OAuth warm-up now targets both the five-hour and seven-day quota windows. It skips explicitly absent windows regardless of sample age, warms weekly-only Claude accounts through their seven-day window, preserves known active targets when another window is stale or missing, prioritizes successful response observations over older snapshots, bounds successful reevaluation by the normal cadence when a target remains unknown, and defers until reset when the weekly window is exhausted.

- New Gemini subscription sign-ins and reconnects use the Antigravity OAuth client with browser sign-in and localhost callback-URL paste. Operators MUST configure `[oauth.antigravity].client_id` and `[oauth.antigravity].client_secret`; cc-lb no longer embeds Antigravity client credentials. Existing Gemini CLI enterprise grants retain their `gemini_cli` profile; refresh, signing, and quota polling use the credential's issuing profile. Added `[oauth.antigravity]` configuration. Antigravity quota polling now uses Code Assist `retrieveUserQuotaSummary`, like Gemini CLI sign-ins. Labeled `5h` and `weekly` summary buckets map to `gemini_5h` and `gemini_7d` for Gemini models, or `third_party_5h` and `third_party_7d` for Claude and GPT-OSS models. Unlabeled buckets retain period-unknown raw meters. Google retired Gemini CLI consumer login on [June 18, 2026](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-users-to-the-antigravity-agentic-coding-platform/).

- The admin web adapts to the connected providers. Single-provider deployments keep the existing layout. Multi-provider deployments get provider pool quota cards, provider pages, and a principal-by-provider usage table. Upstreams are grouped by provider, Add Upstream starts with provider selection and supports ChatGPT and Gemini subscription sign-in, and upstream details show each provider's quota windows, connection details, and warm-up controls with plugin selection.

- OpenAI Responses WebSocket `response.create` frames now pass through the selected shape plugin before upstream dispatch. The plugin's shaped body is honored, while its URL and method remain host-owned; shaped headers are applied at provider connection open when possible. Upstream WebSocket event frames use the OpenAI SSE-event transform hook with unchanged, replacement, and drop semantics. Buffered response transforms do not apply to WebSocket frames.

- Subscription warm-up now covers Anthropic, OpenAI ChatGPT, and Gemini OAuth upstreams, including both Gemini CLI and Antigravity profiles. New OAuth sign-ins enable it by default. The admin API exposes the toggle, status, manual fire, and history. Warm-up evaluates reported five-hour and weekly windows, ignores absent windows, and sends provider-specific minimal requests when a target is idle or unknown. Antigravity upstreams also warm the Claude and GPT-OSS quota group separately (see Added). OpenAI and Gemini models are configurable with `[warmup].openai_model`, `[warmup].gemini_model` (Gemini CLI), `[warmup].gemini_antigravity_model` (Antigravity), and `[warmup].gemini_third_party_model`.
- OpenAI and Gemini OAuth warm-up now support provider-qualified shape plugins. Admin create/update rejects plugins without the upstream provider's shape export. Plugins see native Responses or Gemini `generateContent` input before the normal OAuth signer and Code Assist envelope.
- Realtime and Gemini Live WebSocket request events now classify under the existing event kinds: OpenAI Realtime WebSocket events as `openai_responses` and Gemini Live WebSocket events as `gemini_generate_content`. Route-aware authentication failures retain those route classifications.

- OpenAI Responses stateless reasoning `encrypted_content` items now retain upstream affinity across buffered and streaming responses, preventing replay from silently crossing to another credential when the owning upstream is unavailable. ([#1077](https://github.com/isac322/cc-lb/issues/1077))
- Provider-native prompt-cache observations now preserve OpenAI Responses boundaries and scoped identities plus Gemini implicit and explicit cache evidence, while leaving Anthropic breakpoint semantics unchanged. Request events and diagnostics distinguish positive, zero, invalid, and absent provider evidence without recording raw prompts or cache keys. (#1126)
- Provider-native prompt-cache routing now gives older OpenAI Responses requests a scoped soft preference when `prompt_cache_key` evidence and native pricing are available. GPT-5.6+ accounting keys, Gemini implicit cache evidence, unknown scopes, and missing rates remain neutral; explicit Gemini `cachedContent` keeps hard owner affinity. (#1127)

- API-key usage cards now preserve bounded provider error codes and classify documented OpenAI and Gemini billing or spend-limit failures with provider-specific remediation, while Anthropic billing-stop behavior and proxy responses remain unchanged. ([#1213](https://github.com/isac322/cc-lb/issues/1213))

### Fixed
- Replacing an OpenAI or Gemini OAuth credential clears the account's current quota readings without deleting history. Until the new account reports usage, its quota is unknown instead of showing the previous account's values. ([#1449](https://github.com/isac322/cc-lb/issues/1449))
- Grok conversations recorded before cc-lb tracked teams can now move to another subscription on the original account's current team when that account is disabled or at 100%. Previously they stayed on the original account and returned `409` or spent credits there.
- OpenAI `reasoning`, `compaction`, and `compaction_summary` items now move unchanged between ChatGPT-subscription (`openai_oauth`) upstreams instead of being stripped or blocking failover.
- Affinity for Anthropic containers, stored OpenAI and xAI response IDs, and OpenAI conversations now lasts at least 30 days, matching provider retention, even when `upstream_affinity.ttl_days` is shorter.
- xAI image and video requests with Files API inputs, and Gemini OpenAI-compatible chat requests with `extra_body.google.cached_content`, now route only to the upstream that owns the referenced file or cache.
- Federation audience filters now match array-valued OIDC `aud` claims as well as string claims.
- Admin web buttons with tooltips now respond to the first click, including **Download TOML** in Settings. ([#1501](https://github.com/isac322/cc-lb/issues/1501))

- A Gemini OAuth warm-up that gets a 2xx response is no longer recorded as a success by default. Gemini sends no quota headers, so cc-lb now polls the account's quota right after the request. A started window records `success` with the real reset; a window that is still unused records `permanent_failure` with reason `window_not_started` and leaves `last_warmup_at` unchanged. If the poll fails, the attempt is recorded as before.
- Gemini OAuth warm-up on Antigravity accounts now starts the Gemini models quota window. Previously, Antigravity used `gemini_model` (`gemini-2.5-flash-lite`), which that group does not meter, so warm-ups reported success while the window never started. Antigravity now uses the new `[warmup].gemini_antigravity_model` (default `gemini-3.8-flash-tiered`). `gemini_model` now applies only to Gemini CLI credentials, and its default is unchanged; if you set it for Antigravity accounts, move that value to `gemini_antigravity_model`.
- Gemini OAuth warm-up no longer fails every attempt with 404 `not_found`. Google retired the previous Antigravity defaults, `gemini-3.8-flash-low` and `gpt-oss-120b-medium`; the defaults are now `gemini-3.8-flash-tiered` and `claude-sonnet-5-5-low`. The third-party default must belong to Google's "Claude and GPT models" group (Claude Opus 5.5 and Claude Sonnet 5.5): older Claude models such as `claude-sonnet-4-6` return 200 without starting the window.
- OpenAI accounts that report no credits (Team members, and Free or Pro accounts without purchased credits) no longer show a Credits field labelled `Unavailable` or `0`, and no longer mark the OpenAI pool credit balance as partial. Accounts with a non-zero balance, unlimited credits or a credit limit are unchanged.
- Gemini Claude/GPT-OSS windows that have not started no longer go stale or appear as raw `3p-5h` / `3p-weekly` meters. Google reports an unused window without a reset time; cc-lb now records it as the canonical window at 0%, shown as **Not started**.
- A Gemini warm-up whose window reports zero usage and no reset after the request is now recorded as `permanent_failure` with reason `window_not_started`. Previously such an attempt fell back to the HTTP 200 and, when an old reading from days earlier was still on record, was recorded as `success` with reason `window_already_active`.

- OpenAI and Gemini OAuth upstream cards now always show a **Connect** or **Reconnect** button on the **Connection** section header, matching Anthropic OAuth. Removed unused error strings (`refresh_token_reused`, `refresh_token_invalidated`, `invalid_grant`) from the web reconnect classifier that the server never persists.
- Live proxy requests and periodic usage polls now persist `status_401` (with `expected_oauth_token_generation` fencing) when a refreshable OpenAI, Gemini, or Anthropic OAuth credential still receives HTTP 401 after a successful forced token refresh, excluding the upstream from routing and scheduled polling until reconnected. Forced OAuth refreshes also expedite any matching unstarted `Pending` scheduled refresh job to run immediately instead of waiting behind its pre-expiry `run_at` schedule.

- Preserve Gemini generation request-event diagnostics after immediate response-body drop for JSON/SSE header mismatches and incomplete SSE events detected by the final framing check after upstream reading. Earlier SSE inspection-limit failures are outside this change. ([#1308](https://github.com/isac322/cc-lb/issues/1308))
- Reject successful JSON responses from Gemini API-key upstreams when a native `streamGenerateContent` request explicitly selects `alt=sse`. Emit the existing SSE error and record the framing failure without reading the upstream JSON body; OAuth and non-SSE response handling remain unchanged. ([#1308](https://github.com/isac322/cc-lb/issues/1308))
- Cost metrics now retain request attribution until asynchronous pricing arrives, so completed requests contribute their known cost once. Unknown prices no longer create zero-cost series; pending prices remain bounded by the metrics subscriber's capacity and TTL. ([#1299](https://github.com/isac322/cc-lb/issues/1299))
- Responses WebSocket now preserves `store:false` encrypted-reasoning ownership across connections, checks it against live response owners, and acknowledges client close frames. Existing affinity rows remain compatible. ([#1296](https://github.com/isac322/cc-lb/issues/1296))
- OpenAI Responses WebSocket clients can reuse the same connection after an idle upstream fails or sends an invalid event. The proxy replaces the upstream connection when needed without sending an unsolicited error. Native connection errors that affect active turns are still forwarded unchanged. ([#1465](https://github.com/isac322/cc-lb/issues/1465))
- The Plugins catalog and detail page use the backend registry description for every provider pool, removing contradictory quota guidance for OpenAI and Gemini. ([#1297](https://github.com/isac322/cc-lb/issues/1297))
- Plugin author documentation lists the host-supported wire versions for all six hooks, with an automated parity check across the guide, site, and wire crate README. ([#1297](https://github.com/isac322/cc-lb/issues/1297))
- One WASM module can occupy both router and shape slots without rejecting requests or omitting shape hooks. Detaching either slot preserves the other. Runtime integrations must pass the new `RuntimeSlotRole` argument when constructing slot keys. ([#1297](https://github.com/isac322/cc-lb/issues/1297))
- OpenAI upstream quota captions now use the observations selected for the displayed credit status and balance. Unused stale headers no longer mark fresh credits stale. Request tables reserve readable principal, upstream and model widths, with horizontal scrolling inside narrow tablet panels. ([#1300](https://github.com/isac322/cc-lb/issues/1300))
- Provider-filtered dashboard summaries now apply the same HTTP 401/403/404 exclusion as the global summary. SQLite and PostgreSQL upgrades preserve global counts and reconstruct upstream attribution in resumable batches. Exclusions with missing raw events, and historical SQLite events without an original upstream UUID, remain global-only. ([#1300](https://github.com/isac322/cc-lb/issues/1300))
- Scheduled OpenAI Responses prompt-cache renewals now normalize `input_tokens` to uncached net tokens, preserve reported native cache-write `Option` counters (`None`, `Some(0)` and positive splits) and compute renewal costs through the shared usage-snapshot pricing path. Ordinary usage-rollup ingestion now records priced, unpriced and unmetered request counts alongside known cost totals. Existing rollups and old-worker gaps receive no historical pricing classification, even when raw events remain; they stay `unknown` or `partial`, including zero-token legacy gaps. Known positive subtotals remain visible. Dashboard validators invalidate older pricing semantics, and Overview, principal consumption, estimated API-key usage and request details distinguish unavailable or partial prices from known zero. Independent category-cost backfill and Gemini model-identity merging remain supported. ([#1280](https://github.com/isac322/cc-lb/issues/1280))
- Usage charts now keep model names separate from internal series keys, preserving time coordinates, tooltip labels and unknown-price legend states when names collide with chart metadata. Known-cost share headings fit long amounts without overflowing adjacent columns. ([#1280](https://github.com/isac322/cc-lb/issues/1280))
- Subscription quota aggregates now exclude explicit absence from eligible and missing-observation counts for every provider. `/admin/v1/subscription-quotas/aggregate` and Anthropic pool snapshots/history select the newest whole observation across cache, durable latest rows, and raw checkpoints; a newer `Absent` observation tombstones older numeric checkpoints while retaining historical rows. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- Gemini quota polling no longer guesses `retrieveUserQuota` periods from reset distance. Each poll makes at most one fallback fetch, preserves `429` throttling, and avoids false `Absent` writes when fallback requests fail. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- The Upstreams detail drawer now distinguishes `No quota reading yet`, `Not offered`, and period-unknown raw meters. `PaceLegend` appears only when a displayed meter carries pace information. ([#1279](https://github.com/isac322/cc-lb/issues/1279))
- Upgrade note: pre-upgrade misclassified Gemini canonical rows age out unless a labeled summary poll supersedes them first. Rolling upgrades briefly mix old and new aggregate eligibility counts until all replicas update.
- Fixed scheduler retry ordinals to start at 1, so Maintenance jobs get one retry and Adaptive jobs get five instead of dead-lettering on their first failure. Positive handler delays now honor `max_delay` without jitter; zero delays are rejected. SQLite and PostgreSQL workers durably reschedule the same row as `Pending` or persist dead letters as `Killed`, fencing writes by the task's lease and attempt. During mixed-version rolling deploys, older workers still mark `Retry` outcomes `Done` until drained. ([#1281](https://github.com/isac322/cc-lb/issues/1281))
- Responses WebSocket stream-termination metrics now use the assigned `route_info.upstream_name`, with `"unknown"` only when a dispatched turn fails before upstream assignment. Clean provider `response.incomplete` turns now record `outcome="completed"`, settle observed usage as complete, and store credential-scrubbed, redacted, bounded `incomplete_details.reason` in `upstream_stream_warning_*`, replacing `proxy_error`/`transport_error` and `upstream_stream_error` classification. The assigned upstream signer scrubs the reason before redaction and bounding. Explicit non-null `response.error` handling is preserved; earlier stored rows retain their recorded values. ([#1278](https://github.com/isac322/cc-lb/issues/1278))
- Proxy HTTP mounts now share UUIDv7-backed `req_server_<uuid>` fallback request IDs and ignore blank or non-ASCII client request-id headers. Valid client IDs, admin `req_admin_<n>` counters, and WebSocket `req_core_<n>` IDs stay unchanged. Gemini HTTP proxy timeouts now return a `504 DEADLINE_EXCEEDED` JSON error; `tower_timeout` event recording, non-Gemini timeout responses, and pre-authentication silence stay unchanged. Authenticated scoped Gemini Live handshakes now persist one `404 operation_not_supported` event for unsupported URIs with the message `GET <canonical-path> is not supported by cc-lb yet`. With no eligible Gemini API-key upstream, they return Gemini `503 UNAVAILABLE` JSON and record `route_no_upstream_after_filter` instead of `upstream_5xx`. Drain closures while waiting for the setup frame now record `101 drain_rejected`. ([#1277](https://github.com/isac322/cc-lb/issues/1277))
- Antigravity Gemini OAuth request signing now omits `"requestType": "agent"` and preserves non-empty caller `requestId` values on pre-wrapped `/v1internal` envelopes. It qualifies bare tiered `/v1beta` model families (`gemini-3.8-flash`, `gemini-3.7-flash`, `gemini-3.6-flash`, `gemini-3.1-pro`, `gemini-4-carbon`, `gemini-4-argon`, `gemini-4-hydrogen`) from `generationConfig.thinkingConfig.thinkingLevel`. It leaves `gemini_cli` grants, `countTokens`, and non-tiered models unchanged. ([#1276](https://github.com/isac322/cc-lb/issues/1276))
- Keep-alive classification now treats terminal `SubagentHandback` and `EndConversation` tool calls as `UserTurn`, stopping renewals when a subagent hands back control or a conversation ends.
- Codex OAuth prompt-cache renewals now request SSE and decode terminal Responses usage, fixing the `Stream must be set to true` rejection. API-key and Anthropic renewal modes are unchanged. ([#1298](https://github.com/isac322/cc-lb/issues/1298))
- Keep-alive follow-up attribution now uses routed serving cache breakpoints and falls back to the same session when prefix hashes diverge. The fallback requires the same principal, upstream, and model, a positive renewal cache read, and a follow-up within the renewal's TTL that reads at least as many cached input tokens. Each cycle still receives avoided-token credit only once.
- Cache keep-alive sessions now show a neutral “In use” state while real traffic pauses renewals, instead of prematurely showing a final cancellation. The state remains tracked and visible without counting as renewing; a request marker that outlives its configured deadline shows an incomplete-request explanation without inventing an abort or error.
- Cache keep-alive cancellation badges, filters, and detail panes now classify retained renewal history within the selected horizon. Follow-up evidence survives housekeeping through its renewal's full TTL window.
- Keep-alive ownership metadata now expires after session removal and the configured request protection window, instead of retaining every identity forever. Epoch-bound, expiring request tickets prevent late completions from claiming a recreated owner or applying one cache identity's ticket to another during failover.
- Keep-alive owner metadata is isolated from legacy writers, and a temporary marker-anchor fence protects supported 2.2.x/master rolling upgrades without changing active duration limits or client responses. Deployments upgrading from 2.1.x or older should drain old pods or upgrade to 2.2.x first.
- Completed requests now finalize captured generic subagent retirements, including when a newer request superseded only the main owner. Failover that removes every eligible cache breakpoint also retires the original owner instead of leaving a false paused-request marker.
- Completed requests now finalize their captured keep-alive owners as “Request completed, renewal not possible” when renewal is unavailable, including terminal provider errors, refusals, configuration changes, and unusable or affinity-rejected responses. Incomplete streams, transport failures before terminal proof, and pre-terminal aborts retain the neutral deadline fallback.
- Keep-alive ownership now survives raw-passthrough shaping fallbacks without a renewal snapshot. Paused request cycles keep follow-up evidence pending through the last renewal's TTL window while remaining inactive and showing no Next renewal.
- SSE response-transform fail-open now preserves keep-alive snapshots and native terminal detection while forwarding the original response bytes.
- Cache keep-alive sessions that stop at the renewal cap now store the full number of renewals sent (12/12 instead of 11/12). The admin sheet no longer rejects a page when a session carries a newer cancellation reason. It shows a status badge for every state and tells apart threads that share a short ID prefix. Rail and renewal-list times show the date when they fall on another day. The session detail groups renewals by cycle, shows follow-up outcome counts, and no longer shows stale live details after a session ends.
- The cache keep-alive admin sheet now shows at least as many attempts as the renewals recorded in a session's current cycle, so sessions capped by earlier releases read 12/12 instead of 11/12. A thread label that showed only its short ID prefix gains a distinguishing tail when another thread with the same prefix appears, for example after widening the time range.
- Pool quota pace ticks and "Resets in" now follow each subscription account's own provider window instead of a fixed calendar window. The aggregate response adds `pool_pace_fraction` (elapsed share of each contributing account's observed window, weighted like utilization and drawn from the same accounts as the displayed usage, so OpenAI and Gemini leave out stale accounts) and `next_reset_unix_secs` (soonest observed account reset), so a pool whose accounts are mostly exhausted no longer reads as behind pace.
- Overview and provider pages now hide behind the setup checklist only when the current scope has no upstreams. A scope with upstreams but no principal or no requests yet shows the full overview with a setup note in the principal area.
- Pool quota legend headings `Used` and `Resets in` now sit over their own columns; they were shifted one column left on every Overview and provider page. Upstream quota rows keep the reset countdown together as one phrase ("2시간 후 초기화", "Resets in 2h") instead of splitting it with a column gap, while the fixed words still align across rows.
- ChatGPT subscription upstreams now show OpenAI's published Pro tier names: `ChatGPT Pro 100`, `ChatGPT Pro 200` and `ChatGPT Pro 500` for plan types `prolite`, `pro` and `promax`. They previously showed the Codex CLI labels `Pro`, `Pro (More)` and `Pro (Max)`.
- Gemini subscription (OAuth) streaming requests that the provider rejects now return the provider's own error unchanged, for example `429 RESOURCE_EXHAUSTED`. Cloud Code Assist sends that error as plain JSON under an SSE content type, and cc-lb used to replace it with a local `502 UNAVAILABLE` "incomplete event" frame.
- OpenAI Chat Completions streams now record premature clean EOF as `upstream_response_incomplete` and emit one native SSE error when cc-lb controls the stream framing. A complete emitted `[DONE]` permits a later body fault to finish with a warning; `finish_reason` alone still permits only clean EOF. Provider usage and existing error precedence are preserved. ([#1241](https://github.com/isac322/cc-lb/issues/1241))
- OpenAI and Gemini pool charts now extend fresh unchanged recorded usage to the response time within the heartbeat carry bound. Stale observations, changed readings, and recorded null intervals remain unextended, and snapshot counts still include only recorded history. ([#1242](https://github.com/isac322/cc-lb/issues/1242))
- OpenAI and Gemini pool quota history now tracks successful observation age per upstream and window, excludes stale readings from current utilization, and preserves recorded stale intervals after recovery. Provider cards show observation age and stale warnings; unavailable readings stay blank. PostgreSQL upgrades preserve the existing Anthropic history table and start OpenAI/Gemini history in an empty table. ([#1234](https://github.com/isac322/cc-lb/issues/1234))
- Admin upstream lists, detail headers, and OAuth account cards now show provider plan names for ChatGPT and Gemini subscriptions. Account names, emails, and workspace or project identifiers stay in their appropriate identity surfaces without repeating under Connection. Claude's legacy Max 20x and Max 5x identifiers display as Ultra and Max.
- Codex OAuth quota polling and response headers now retain provider-reported credit state, route exhausted base windows through the existing Overage tier when credits are available, and expose credit availability and balances in the admin quota views. Balances remain provider-reported credit strings; the exhausted-with-credits routing case was not measured live. ([#1227](https://github.com/isac322/cc-lb/issues/1227))
- The admin warm-up card now opens the current effective shape-plugin config for Anthropic, OpenAI, and Gemini OAuth upstreams, including the registry ID, wire version, exact JSON, and copy action. Saving or clearing a plugin refreshes that view immediately. Help controls now use accessible buttons with mobile touch targets. ([#1228](https://github.com/isac322/cc-lb/issues/1228))
- Admin OAuth reconnect results now use provider-aware account and renewal copy, including accurate ChatGPT and Google recovery guidance and refreshing-token lifetime text. ([#1222](https://github.com/isac322/cc-lb/issues/1222))
- OpenAI and Gemini OAuth reconnect latches now preserve same-generation terminal refresh failures when a delayed transient refresh status arrives, keeping affected accounts out of routing and visible for admin reconnection. ([#1221](https://github.com/isac322/cc-lb/issues/1221))
- Active frame-only Shape plugins now remain in their provider's pipeline without requiring a request-shape hook; absent and noop frame hooks remain inactive. ([#1191](https://github.com/isac322/cc-lb/issues/1191))
- OpenAI organization usage and cost reports now follow bounded opaque cursors across all pages, and successful OpenAI API-key creates, replacements, and first successful Re-checks enqueue an immediate usage poll. Incomplete reports remain stale without advancing their success timestamp. ([#1214](https://github.com/isac322/cc-lb/issues/1214))
- Admin principal details now expose the existing cache keep-alive controls for OpenAI API-key and OAuth upstreams within the active provider scope, while labeling GPT-5.6+ Responses 30-minute renewal and 12-hour retention semantics. ([#1211](https://github.com/isac322/cc-lb/issues/1211))
- V2 and V3 Wasm filter requests now remove case-insensitive `key` query parameters before encoding, matching V1 while preserving other query parameters and credential-header redaction. ([#1193](https://github.com/isac322/cc-lb/issues/1193))
- Corrected the HTML guide and documentation site to describe all six provider upstream kinds, native route boundaries, provider-specific setup, and OpenAI Responses keep-alive limits without claiming Bedrock or Vertex support. Added a focused documentation parity check. ([#1031](https://github.com/isac322/cc-lb/issues/1031))
- OpenAI and Gemini native model IDs no longer emit Anthropic unknown-alias warnings; Claude alias resolution and the separate cache-threshold diagnostic remain unchanged. ([#1196](https://github.com/isac322/cc-lb/issues/1196))
- Native OpenAI Responses/Chat and Gemini image-token admission now uses model/detail or resolution quantities instead of encoded payload length, with bounded header inspection and explicit allowances when dimensions or model rules are unavailable. Anthropic image/cache estimates, provider usage reconciliation, and image-rate pricing are unchanged. ([#1182](https://github.com/isac322/cc-lb/issues/1182))
- OpenAI Responses SSE streams that end cleanly before `response.completed`, `response.incomplete`, or another terminal event now emit a typed `response.failed` event and record `upstream_response_incomplete`, while preserving observed usage and native provider error precedence. ([#1180](https://github.com/isac322/cc-lb/issues/1180))
- Direct admin API creates now default `warmup_enabled` to `true` for Anthropic, OpenAI, and Gemini OAuth upstreams while preserving API-key warm-up restrictions. ([#1179](https://github.com/isac322/cc-lb/issues/1179))
- OpenAI Responses cache keep-alive now uses the documented `prompt_cache_options.ttl` and 30-minute default for supported GPT-5.6+ requests, honors the selected breakpoint's lifetime in message content and function/custom tool-output arrays, and preserves the 12-hour no-read-re-anchoring rule. ([#1162](https://github.com/isac322/cc-lb/issues/1162))
- OpenAI Responses API-key keep-alive now preserves client-supplied `OpenAI-Organization`, `OpenAI-Project`, and `OpenAI-Processing-Region` selectors for the selected upstream, leaves absent selectors absent, and keeps credentials signer-owned; OAuth behavior is unchanged. Historical snapshots without selector values require a fresh real request to capture them. ([#1181](https://github.com/isac322/cc-lb/issues/1181))
- Cached generation input now uses provider-owned catalog rates, including service-tier and context-threshold overrides, instead of being recorded as known zero. Missing rates keep actual costs unknown, and managed-key CostUsd accounting retains the admitted estimate as liability rather than refunding it as free usage. Keep-alive history and hit counts remain available when a renewal's actual cost is unknown. ([#1163](https://github.com/isac322/cc-lb/issues/1163))
- Gemini requests now preserve both `service_tier` and `serviceTier` for tier-aware routing and cost reservations without rewriting forwarded bytes. Request history retains the requested thinking level separately from reasoning effort and continues to use observed response tiers for completed-request pricing. ([#1166](https://github.com/isac322/cc-lb/issues/1166))
- Overview `Pool quota usage` now carries the latest fresh reading forward to the end of the visible time range and clamps pre-range anchors to the range start when quota utilization is unchanged between hourly heartbeat snapshots, while keeping the snapshot count caption limited to recorded snapshots.
- Keep-alive classification now treats a `StructuredOutput`-only terminal `tool_use` as a user-turn boundary, while mixed regular tool use and an uninvoked `end_turn` completion tool remain agent-in-turn. ([#1155](https://github.com/isac322/cc-lb/issues/1155))
- Provider-specific generation requests with an effective `OutputTokens` limit now require an output bound recognized for that operation; requests without one are rejected before upstream dispatch with `400 invalid_request_error` and no retry hint, while requests without that limit remain unchanged. ([#1089](https://github.com/isac322/cc-lb/issues/1089))
- Streaming request events now record content-delta counts and first/last content timing for OpenAI Chat/Completions, OpenAI Responses, and native or OAuth Gemini streams. ([#1080](https://github.com/isac322/cc-lb/issues/1080))
- WebSocket provider handshakes now share the host-keyed circuit breaker with HTTP requests. Provider `5xx` responses, transport failures, and timeouts count toward the breaker, while `4xx` and other non-`5xx` responses do not. Handshake errors use generic `upstream_unavailable` codes while preserving provider status and bounded rate-limit context before and after upgrade, and an open local breaker returns generic `502 upstream_unavailable`; existing no-reconnect and no-failover behavior is unchanged. ([#1084](https://github.com/isac322/cc-lb/issues/1084))
- WebSocket breaker admission is now scoped to each stable upstream UUID and namespaced separately from HTTP's host-keyed breaker, so failures on one upstream do not block healthy upstreams. ([#1114](https://github.com/isac322/cc-lb/issues/1114))
- Realtime and Live WebSocket admission now exposes bounded session identity to routing filters and publishes rejected principal-limit decisions through the shared audit and metrics path. Connection observations retain bounded native close/I/O diagnostics and provider handshake request IDs, publish active response-started and cumulative usage updates, and inject the current W3C trace context after signing when OpenTelemetry tracing is enabled. Live usage snapshots retain thinking/tool-use counts and cache evidence. Upgraded connections keep status `101` and exactly-once terminal settlement. ([#1167](https://github.com/isac322/cc-lb/issues/1167))
- OpenAI and Gemini OAuth subscription signers now refresh expired credentials before signing and retry once after provider `401` responses instead of sending a stale access token. ([#1079](https://github.com/isac322/cc-lb/issues/1079))
- OpenAI Responses local SSE failures now emit typed `response.failed` events with sequence numbers, available response IDs, and safe native error details. Emitted provider failures retain precedence over later upstream faults, transformed output controls terminal recognition, and streaming HTTP framing permits local failures without a stale `Content-Length`. Local buffered, principal, and collected-body failures use native OpenAI and Gemini error envelopes at their existing statuses. ([#1165](https://github.com/isac322/cc-lb/issues/1165))
- PostgreSQL fenced cache keep-alive inserts and replacements now persist the real request's `cycle_id` instead of dropping it. ([#1100](https://github.com/isac322/cc-lb/issues/1100))
- HTTP request events now extract reasoning metadata from provider-native request shapes: OpenAI Chat `reasoning_effort`, OpenAI Responses `reasoning.effort`, and Gemini `generationConfig.thinkingConfig.thinkingBudget`, while preserving Anthropic metadata. ([#1081](https://github.com/isac322/cc-lb/issues/1081))
- Admin cache keep-alive read models now align terminal states, filters, and activity projections; retain successful-hit and exact-spend totals through session reset and purge; use aggregate summary reads; report unknown evidence instead of false savings; and surface truthful UI read/conflict states across SQLite and PostgreSQL. Retained history is not a lifetime total. ([#1049](https://github.com/isac322/cc-lb/issues/1049))
- Admin cache keep-alive activity now includes follow-up evidence that starts after renewal dispatch, even when it falls within the renewal's completion second. ([#1101](https://github.com/isac322/cc-lb/issues/1101))
- SQLite Apalis housekeeping now uses application storage for `cache_keepalive_sessions` while keeping Apalis `Jobs` and `Workers` in the derived scheduler SQLite file. It recovers stale running sessions, purges stale pending and expired sessions, kills stale running cache keepalive jobs, retains fresh queued/running work, and lets normal retention remove terminal rows later; no new configuration, schema, or migration is required. ([#1043](https://github.com/isac322/cc-lb/issues/1043))
- Packaged admin theme bootstrap and font assets now use same-origin files, preserving the existing strict `script-src` and `font-src 'self'` CSP without loosening policy. ([#1064](https://github.com/isac322/cc-lb/issues/1064))

- Recent request-event reads use SQLite's `+ts` optimizer predicate only for `since=0` with a saturated upper bound; bounded time ranges retain their existing seekable `ts` predicates. PostgreSQL omits the redundant renewal event-kind predicate only when both source and event kind are `renewal`.
- Logs `All kinds` now preserves `source_kind=all` through history, live, delta, and histogram requests, so keepalive renewal rows appear without sending invalid `event_kind=all`.
- Delta and SSE event reads now filter before the 500-row matching cap, advance exhausted deltas safely, and retain the existing reset at exactly 500 matching backfill events.
- Keep-alive session, decision, and renewal-event detail lookups no longer return route-level 404 errors behind path-normalizing reverse proxies when IDs contain `/`. Detail IDs travel in query values encoded once. ([#1052](https://github.com/isac322/cc-lb/issues/1052))

- OpenAI and Gemini OAuth subscription routing now uses the same tiered quota, staleness, and pressure rules as Anthropic instead of cache-only ranking. Exhausted OAuth accounts fall back to healthy subscriptions or API keys; OpenAI Pro skips an absent five-hour window, and Gemini uses the requested model family's quota buckets.
- Claude OAuth accounts whose provider reports no 5-hour limit are now treated as weekly-only in pooled quota aggregates, pool history, and limit-reset nudges; the 5-hour window is omitted when every account is absent. Source-filtered aggregates determine absence only from the requested source. Limit-reset nudges for absent 5-hour windows recompute `at_limit` even when the provider omits the exhausted-window list.
- Prompt-cache keep-alive now applies cache anchor age only to the initial schedule; cache-hit renewals use the full configured TTL-minus-lead interval.
- Disabling or clearing keep-alive now retains accounting and charges completed hit/miss renewals exactly once, then cancels without rescheduling; error and unsupported-provider outcomes retain reservation refunds.
- Keep-alive classification now uses transformed client-facing tool names in SSE and buffered responses, while usage, provider errors, and affinity retain the original upstream response.
- Corrected keep-alive operator guidance for emitted metrics, cancellation scope, disable behavior, and unsupported-provider versus missing-upstream terminal reasons.
- Renewal request events now retain the originating thread id for thread-scoped sessions, including agent-scoped sessions.
- Keep-alive snapshot capture, trimming, renewal shaping, and persistence now preserve shaped JSON object key order without changing canonical routing hashes.
- Authenticated, non-auxiliary real requests now retire the matching active keep-alive generation before upstream dispatch, preventing queued renewals during response-header waits and streaming. Failed real requests do not resume the old snapshot. ([#1051](https://github.com/isac322/cc-lb/issues/1051))
- The admin web now hides explicitly absent Claude 5-hour windows from quota cards, history charts, pool legends, usage tables, and upstream rows while preserving normal 5-hour readings and mixed-fleet alignment.
- Cache keep-alive rescheduling now returns its own updated session snapshot on SQLite and PostgreSQL, and SQLite real-request replacement captures its result before commit. Concurrent completions can no longer make stale work enqueue or overwrite a newer generation's payload. ([#1042](https://github.com/isac322/cc-lb/issues/1042))
- Admin health, status, and scheduler status now report the server-resolved build provenance instead of crate-local unknown values. ([#1054](https://github.com/isac322/cc-lb/issues/1054))
- Streaming requests receiving finite non-SSE JSON bodies (`application/json` or `+json`, including chunked JSON without `Content-Length`) now run the buffered response transform once over the complete, bounded body; bodies above the response cap return 502 without invoking the hook. Buffered `transform_response` hooks run only on semantic JSON bodies and Gemini OAuth envelopes; other non-JSON bodies skip the hook on both streaming and non-streaming routes. Non-SSE binary or non-JSON streaming responses (`audio/*`, `application/octet-stream`, etc.) relay chunks immediately, preserve local rate-limit headers, and skip buffering, SSE semantic parsing, and buffered hook execution. Ordinary JSON responses remain outside the ingress cap. ([#1278](https://github.com/isac322/cc-lb/issues/1278))
- Client closes after Anthropic `message_stop` or OpenAI Responses `response.completed` or `response.incomplete` now finalize streams with observed usage and limit reconciliation instead of 499 cancellations. Abnormal Anthropic stops retain refusal or context-window classification, while upstream and proxy errors keep precedence. OpenAI Responses streams are recognized as SSE when the upstream omits `Content-Type`.
- Mid-stream `error: null` fields no longer classify OpenAI Responses completion events as provider errors.
- Cache keep-alive turn claims now accept a published `pending` session once its encrypted payload is stored, preventing a due worker from acknowledging the job `Done` as a no-op before the producer's post-publish `enqueued` mark completes.
- OpenAI `gpt-image-1` image responses and token-billed audio transcription responses now retain documented input and output token usage in request events; duration-based audio usage, binary speech responses, and image models without documented token usage remain unchanged. ([#1093](https://github.com/isac322/cc-lb/issues/1093))

- Gemini tool-use prompt token usage is now preserved as a separate optional request-event component, while ordinary input/output and billing semantics remain unchanged. ([#1090](https://github.com/isac322/cc-lb/issues/1090))
- Native cache observations now preserve OpenAI write totals and lifetime counters through diagnostics, state, metrics, and storage. Request-log prompt totals add the native write aggregate once; lifetime buckets are not added again. Direct WebSocket cost settlement includes native writes and retains admitted liability when their cost is unknown. Gemini analysis uses the URL model, and malformed usage or unsupported model/API combinations remain unknown. ([#1164](https://github.com/isac322/cc-lb/issues/1164))
- Principal cache keep-alive settings now label the shared renewal lead inputs for both Anthropic (`5m` / `1h`) and OpenAI Responses (`30m` renewal / non-renewed `12h` retention), and the admin plugin library and plugin detail usage views now show inline error and stale-refresh notices with Retry instead of empty states when fetches fail. ([#1282](https://github.com/isac322/cc-lb/issues/1282))

### Security

- OAuth PKCE sign-in no longer logs authorization-code, state-token, or code-verifier fragments or the exchange-time verifier-derived challenge. The public authorization challenge is logged only at DEBUG; token-exchange endpoint, client, redirect, and length diagnostics remain available. ([#1009](https://github.com/isac322/cc-lb/issues/1009))
- PostgreSQL storage, startup preflight, and scheduler connections now preserve the URL's `sslmode` or `ssl-mode` when the corresponding pool `sslmode` is omitted, instead of silently replacing it with `prefer`. Explicit pool modes still override the URL; the scheduler resolves its mode independently of the storage pool. ([#1053](https://github.com/isac322/cc-lb/issues/1053))

### Upgrade notes

- Strict PostgreSQL URL TLS modes now apply when the corresponding pool `sslmode` is omitted. Connections may fail until the database and client TLS configuration satisfy that policy. Remove redundant `prefer` settings from `storage.pool.sslmode` and `scheduler.separate_pool.sslmode` to inherit the URL; explicit `prefer` or `disable` continues to override strict URL modes.
- SQLite migration `0102_provider_quota_windows.sql` widens the quota-window `CHECK` constraints in place through SQLite's documented `writable_schema` procedure; it does not copy quota rows or require startup space proportional to table size. The migration remains transactional, bumps the schema version, and runs `integrity_check`; PostgreSQL uses in-place constraint changes.

## [2.2.1] - 2026-11-04

### Fixed

- PostgreSQL scheduler startup now moves a pre-`2.2.0` `cc_lb_scheduler._sqlx_migrations` ledger into `apalis._sqlx_migrations` and updates the `20220530084123` checksum to match `apalis-postgres` `1.0.0` before running pending scheduler migrations, including recovering from an empty `apalis._sqlx_migrations` table left by a failed `2.2.0` boot. ([#1047](https://github.com/isac322/cc-lb/pull/1047))

### Upgrade notes

- Deployments upgrading directly from `2.1.0` or earlier must still drain and stop all pre-`2.2.0` replicas and scheduler workers before starting `2.2.1`, as `2.1.0` binaries cannot read keep-alive v2 frame codecs `2` and `3` or the Apalis `1.0.0` scheduler queue encoding. If an attempted `2.2.0` upgrade already created an empty `apalis._sqlx_migrations` table, `2.2.1` cleans it up and completes the ledger migration automatically at startup.

## [2.2.0] - 2026-11-04

### Added

- `cc_lb_cache_prediction_total{outcome}` exposes request-level prompt-cache prediction outcomes across four fixed values, comparing positive predictions with final observed cache reads.

### Changed

- Prompt-cache attribution now infers one deepest eligible explicit or automatic breakpoint for ordinary responses that predicted no match when usage shows numeric positive `cache_read_input_tokens` and explicit zero cache creation. Flat `cache_creation_input_tokens: 0`, complete nested 5m/1h zero counters, or the complete zero suffix pair `cache_creation_input_tokens_5m` and `cache_creation_input_tokens_1h` qualify. All supplied representations must be complete, valid unsigned counters with consistent totals. Suffix fields are evidence-only; numeric accounting remains unchanged. Missing, null, partial, invalid, contradictory, or positive-creation evidence does not establish this inferred hit. For SSE, omitted or null fields preserve the corresponding prior evidence components; complete numeric flat, nested, or suffix snapshots replace the prior representation and may change evidence state. Partial, malformed, or contradictory snapshots invalidate evidence; partial snapshots cannot be combined into zero evidence. Predicted-match attribution remains unchanged.

- Eligible successful read-only prompt-cache keep-alive renewals now publish observations from the exact transformed dispatched body through a bounded, nonblocking best-effort sink, including final capped renewals. Misses, errors, unsupported providers, and ambiguous usage publish nothing. Publication does not guarantee a synchronous commit, provider acceptance, or cache hit; sink or storage failures do not fail the renewal. Existing keep-alive scheduling and shared-store decisions remain unchanged.

- Updated the embedded Wasmtime plugin host to `50.0.1` (`wasmparser` `0.263.0`), `reqwest` to `0.13.5` with the `ring` TLS provider, `tokio` to `1.54.1`, `hyper` to `1.12.0`, `h2` to `0.4.20`, and the background scheduler to Apalis `1.0.0`. Guest plugins continue using wire version `1` without recompilation, and SQLite scheduler setup restores `PRAGMA synchronous = NORMAL` immediately after Apalis initialization. ([#989](https://github.com/isac322/cc-lb/pull/989))

### Fixed

- Inspected Anthropic Messages SSE streams that end cleanly before a parsed JSON `message_stop` are now recorded as `upstream_stream_error` / `upstream_response_incomplete` while preserving delivered bytes and emitting no synthetic client error frame. ([#1027](https://github.com/isac322/cc-lb/issues/1027))
- Official Anthropic prompt-cache identity now uses schema 6 and excludes only the first exact `x-anthropic-billing-header:` system text block for eligible Anthropic API-key/OAuth upstreams. Custom upstreams remain literal, and serving-candidate cache metadata is used for routing, limit admission, failover, hit/miss metrics, observations, keep-alive, and final diagnostics. Existing v5 observations cold-start through schema filtering without migration.
- Response transforms now preserve upstream `anthropic-ratelimit-unified-*` values for clients after hop-by-hop and framing sanitization, without synthesizing absent values or restoring connection-listed names; plugin input still redacts the full `anthropic-ratelimit-*` family. ([#1026](https://github.com/isac322/cc-lb/issues/1026))
- Prompt-cache keep-alive renewal accounting now preserves Anthropic's nested cache-creation TTL buckets and uses the canonical flat-total fallback semantics. ([#1020](https://github.com/isac322/cc-lb/issues/1020))
- Prompt-cache keep-alive snapshots now materialize the renewal body and model once for reuse during dispatch and accounting. New encrypted payloads store captured body bytes in explicit raw/zstd frame codecs instead of JSON byte arrays; legacy and v2 JSON payloads remain readable and migrate on their next successful cache-hit reschedule. ([#1013](https://github.com/isac322/cc-lb/issues/1013))
- Response-derived Anthropic compaction boundaries now retire an active
  keep-alive generation even when the triggering request has no current cache
  breakpoint. Ordinary no-breakpoint responses remain outside keep-alive
  completion sequencing and do not supersede pending cache-bearing work.
- Local HTTP limit reservations now distinguish impossible Requests, Input, Total, and Cost reservations from temporary window or concurrency exhaustion. Impossible reservations return `429` with `x-should-retry: false`, no `Retry-After` header, and no body delay; temporary window and concurrency rejections retain `Retry-After` and body delays of 60 and 1 second, while output-cap violations remain `400` without a retry hint. ([#1025](https://github.com/isac322/cc-lb/issues/1025))
- Explicit Claude Code auxiliary requests now stay out of prompt-cache keep-alive completion sequencing and generation bookkeeping across classifier fallback, while preserving `unknown`, `subagent`, `main`, and `advisor` reporting and legitimate headerless-turn eligibility. ([#1022](https://github.com/isac322/cc-lb/issues/1022))
- Limit admission now uses a 4,784-token allowance per native Anthropic image instead of counting its base64 payload or URL/file reference as text, with one request-wide 4,000-token floor. Local prompt-cache reservations count prefix and uncached tail once and include the applicable 1-hour write rate. These are admission estimates; actual usage accounting is unchanged.
- Request diagnostics now report `matched_v3_cache_key` and match indices only for an actual selected route match. Routed misses omit those match-only fields while retaining request prefix hashes and cold prediction fields. ([#1006](https://github.com/isac322/cc-lb/issues/1006))
- Prompt-cache routing now defaults `prompt_cache_shadow.grace_margin_secs` to `0` (previously `30`), avoiding early expiry of live cache observations. Explicitly configured grace margins remain effective. Buffered and SSE observations now share the upstream request-dispatch expiry anchor, so TTFB and response generation cannot extend the provider TTL. ([#1002](https://github.com/isac322/cc-lb/issues/1002))
- Prompt-cache keep-alive now skips live requests with enabled thinking, structured output (`output_config.format`), or forced tool choice (`tool` / `any`), recording a `not_tracked` reason instead of sending a renewal Anthropic rejects at `max_tokens: 0`. An incompatible turn cancels any existing active session. Adaptive thinking with automatic tool choice continues renewing unchanged.
  Eligibility checks the actual upstream-shaped body, so shape plugins cannot introduce an incompatible renewal unnoticed; unchanged bodies reuse the existing JSON parse.
- Prompt-cache keep-alive renewals now preserve request `thinking`, `output_config`, and `tool_choice` fields unchanged instead of rewriting `thinking` to `disabled`, include `beta=true` on Anthropic OAuth renewal URLs, and persist terminal failure messages in `cache_keepalive_sessions.error` while resetting `enqueue_state` to `pending`.
- Response-derived Anthropic compaction boundaries now retire the matching
  keep-alive generation instead of scheduling the obsolete pre-compaction
  snapshot. The fence applies to paused and continuation responses, including
  complete SSE assemblies, without relying on gateway hint headers.
- PostgreSQL scheduler workers now drive task polling with a dedicated 1-second interval and auto-reconnecting notification strategy, preventing future-scheduled keep-alive and OAuth refresh jobs from stalling across idle intervals or listener disconnects.

### Upgrade notes

- Existing stored prompt-cache observations keep their recorded expiry and need no migration. Schema-5 observations are cold-started by the v6 hash filter; the new default and dispatch anchor apply to newly recorded or refreshed observations. Set `prompt_cache_shadow.grace_margin_secs = 30` to retain the previous margin.
- Coordinate the upgrade across all replicas and scheduler workers: drain and stop all `2.1.0` instances before starting `2.2.0` writers or scheduler workers. `2.1.0` binaries cannot read keep-alive v2 frame codecs `2` and `3`, and Apalis `1.0.0` updates the scheduler job queue encoding; mixed-version operation is unsupported, and active sessions containing codecs `2` or `3` cannot be downgraded in place. No new `cc-lb` SQLite or PostgreSQL schema migrations are added in this release.

## [2.1.0] - 2026-10-31

### Added

- Prompt-cache keep-alive session tracking now recognizes session identifiers used by Claude Code, Hermes, Aside, OpenCode, and related clients, including session metadata in request bodies. Subagent requests receive an agent-scoped session key, so they do not overwrite or cancel the parent session's schedule. Auxiliary requests such as recap, compaction, session-title, auto-thinking, notification, side, and look-at do not change keep-alive state.

- Prompt-cache keep-alive persistence now fences generations and completion order in durable storage. Older queued or running work becomes a stale no-op when a newer real request supersedes it, and newer completions cannot be replaced by an older completion. PostgreSQL is the recommended backend for multi-replica deployments so all replicas see the same Apalis claims and generation fence.

### Changed

- Keep-alive snapshots are trimmed at the last explicit `cache_control` breakpoint when automatic top-level caching is absent. The trim preserves the matching user `tool_result` after an assistant `tool_use` and keeps a minimal user continuation when the breakpoint ends on an assistant turn. Snapshots larger than the default `8 MiB` are not tracked.

- Keep-alive renewals now require at least `10,000` cached input tokens by default for an `AgentInTurn` response. Responses below that threshold are cancelled with `reason="cached_prefix_too_small"` instead of scheduling a renewal. The principal API exposes `min_cache_tokens` and the classifier controls documented in the runtime-management reference.

- Subscription-quota aggregate reads now deduplicate identical `(upstream, start, end)` token intervals before storage lookup, then scatter the result back to every original interval while preserving the existing response and inclusive-range semantics.

- PostgreSQL request-event retention now deletes bounded batches through stable sequence IDs using `ANY(ARRAY(...))`, preserving cutoff handling and sequence ordering when rows are updated concurrently.

- Pricing and limit calculations now carry total cache-creation input tokens through lifecycle accounting and apply configured token-threshold bands above their cliffs, including sparse tier-specific rates that inherit unspecified components from the default band.

### Fixed

- `POST /v1/messages/count_tokens` now uses the Anthropic Messages capability path, restoring count-tokens routing.

- Outbound HTTP dispatch no longer forwards the client's `Host` header, so HTTP/2 requests use the upstream URL's `:authority`.

- Identity SSE responses with a retained `Content-Length` now finalize lifecycle, usage, and terminal telemetry before yielding the final bytes, preventing a normally completed response from being recorded as `499 client_closed_request`.

- Limit reservations now reconcile or refund exactly once on successful, failed, and cancelled terminal paths. Reconciliation also records a positive delta when measured usage exceeds the reservation.

- Failover no longer sends a request to an Anthropic OAuth upstream that the subscription-preference filter has marked hard-exhausted; the current upstream error is relayed instead.

### Security

- Updated `rustls-webpki` to `0.103.16`, `webpki-roots` to `1.0.11`, and Wasmtime to `49.0.5` for dependency security advisories.

- TLS trust changes with the dependency update: `webpki-roots` removes the emSign ECC Root CA G3 and the C1/C3 roots, and `rustls-webpki` rejects distrusted emSign intermediate keys. Some certificate chains may therefore fail TLS validation.

- Updated `ctutils` from `0.4.2` to `0.4.5` for RUSTSEC-2026-0385, including constant-time mask generation and comparison hardening. The unused Wasmtime global disk-cache feature was removed, and Tokio and zstd moved to their RustSec-fixed release lines.

### Upgrade notes

- Back up the database before upgrading. SQLite migrations `0100`–`0101` and PostgreSQL migrations `0143`–`0144` are forward-only; an older binary cannot run against the upgraded database. To roll back, restore a pre-upgrade backup.
- Building from source now requires Rust `1.99.1` or newer.

## [2.0.2] - 2026-10-16

### Fixed

- Pool quota history snapshots now record all pooled windows (`5h`, `7d`, `7d_fable`) atomically at the same `snapshot_at_unix_secs` whenever any pooled window crosses the `0.001` utilization deadband or 1-hour heartbeat, so slower-moving windows (`7d`, `7d_fable`) remain timestamp-aligned with `5h` without false `null` dropouts on the Overview pool quota chart.
- `/admin/v1/subscription-quotas/aggregate` now refreshes active provider lot observation timestamps and staleness states from `upstream_subscription_quota_latest_v1` and the in-memory quota cache when checkpoint inserts are suppressed by the `0.001` utilization deadband, and computes `missing_capacity_upstreams` and `stale_upstreams` over the latest lot per upstream rather than historical reset cycles.
- PostgreSQL subscription quota checkpoint and pool quota history pre-window anchor queries now use `UNNEST` with `LATERAL (... ORDER BY ... DESC LIMIT 1)` backward index seeks instead of sorting all pre-cutoff rows under `DISTINCT ON`.

## [2.0.1] - 2026-10-16

cc-lb 2.0.1 replaces the hybrid JSON `payload` column in `request_events_v1` with a pure relational schema (99 typed columns, zero TOAST overhead), removes the transitional `request_event_strip_diagnostics` setting and `cc-lb request-events` CLI, enriches `cc_lb.request_diagnostics.v1` lines with self-contained outcome and session-correlation fields while omitting `lookback_prefixes`, and adds bounded lifecycle pruning and deadband deduplication across auxiliary tables.

### Breaking

- Removed top-level `request_event_strip_diagnostics` (`CC_LB_REQUEST_EVENT_STRIP_DIAGNOSTICS`, Helm `config.requestEventStripDiagnostics`) and the `cc-lb request-events` (`export-diagnostics`, `strip-diagnostics`) CLI subcommands. `Config` rejects unknown fields, so configurations and Helm charts (such as chart `0.1.1`) that still set `request_event_strip_diagnostics` must remove the key before starting this release.
- Removed 24 unused or duplicate top-level fields on `RequestEvent` (`cache_state`, `message_id`, `message_index`, `message_count`, `cache_control_block_count`, `cache_prefix_hash`, `matched_v3_cache_key`, `breakpoint_content_block_index`, `matched_content_block_index`, `lookback_distance`, `predicted_cache_read_tokens`, `predicted_cache_creation_tokens_5m`, `predicted_cache_creation_tokens_1h`, `cache_value_micros`, `formula_winner_upstream_id`, `kept_upstream_id`, `quota_urgency_5h`, `quota_urgency_7d`, `quota_urgency_combined`, `quota_warning_multiplier`, `web_search_requests`, `web_fetch_requests`, `inference_geo`, `first_body_chunk_ms`) and 11 duplicate fields on `RequestEventPartial`. The five deep diagnostic fields (`cache_breakpoints`, `cache_control_message_indices`, `routing_trace`, `iterations`, `internal_errors`) are no longer persisted in `request_events_v1` or returned by admin event detail, delta, and stream final responses; they are emitted only to the `cc_lb.request_diagnostics.v1` stdout log when `observability.request_diagnostics_log = true`.
- PostgreSQL migration `0139_request_events_relational_columns.sql` and SQLite migration `0099_request_events_relational_columns.sql` materialize the remaining request-event latency, streaming, and abnormal-stream-error fields as typed relational columns, backfill existing rows from `payload` (in bounded 2,000-row independently committed batches on PostgreSQL), and drop `request_events_v1.payload`.

### Changed

- `cc_lb.request_diagnostics.v1` lines now include eight self-contained outcome and session-correlation fields (`thread_id`, `observed_session_id`, `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `duration_ms`, `upstream_ttfb_ms`), include the selected route's prompt-cache match prediction fields (`matched_v3_cache_key`, `breakpoint_content_block_index`, `matched_content_block_index`, `lookback_distance`, `predicted_cache_read_tokens`, `predicted_cache_creation_tokens_5m`, `predicted_cache_creation_tokens_1h`) when present, and omit `lookback_prefixes` from `cache_breakpoints`.
- `UsagePruner` now prunes `usage_rollups_v2` and `overview_excluded_error_rollups_v1` (`minute` buckets after `min(request_event_retention_days, 14)` days, `hour` buckets after `request_event_retention_days`), `upstream_subscription_quota_checkpoints_v1` and `pool_subscription_quota_history_v1` (after `min(request_event_retention_days, 30)` days while preserving the latest anchor row at or before the cutoff per series), and `cache_keepalive_decisions` and `cache_keepalive_turns` (after `min(request_event_retention_days, 14)` days).
- `upstream_subscription_quota_checkpoints_v1` and `pool_subscription_quota_history_v1` apply a `0.001` (`0.1%p`) utilization deadband so unchanged periodic snapshots and sub-deadband drift do not insert duplicate history rows, and `pool_subscription_quota_history_v1` range queries clamp the latest pre-window anchor row to `since_unix_secs` when the requested window starts in an idle gap.
- PostgreSQL `price_catalog_snapshots_v1` now retains only the latest 3 snapshots on write, matching SQLite.
- Completed (`Done`) Apalis jobs are retained for `min(dlq_retention_days, 1)` day (24 hours by default), while `Failed` and `Killed` jobs retain the full `dlq_retention_days` (30 days by default). Scheduler migration `0011` drops Apalis's duplicate `tidx` / `TIdx` index, storage migrations `0140` (PostgreSQL) / `0099` (SQLite) drop the unused `usage_rollups_v2` interval covering index and legacy `audit_log_v1` actor-subject index, and migrations `0141`–`0142` (PostgreSQL) / `0099` (SQLite) add `idx_cache_keepalive_decisions_ts` and `idx_cache_keepalive_turns_ts` for bounded keepalive history pruning.
- The default `upstream_affinity.ttl_days` is now `7` days (previously `90`). Replay reads do not refresh the binding timestamp, so existing web-search affinity bindings older than 7 days fail closed with `503` and are purged after upgrade unless `upstream_affinity.ttl_days` is explicitly configured higher.

## [2.0.0] - 2026-10-14

cc-lb 2.0.0 is a major release because it changes two parts of the 1.0 contract: the admin API no longer accepts `api_key_env` on upstreams, and three Prometheus request metrics are replaced by attributed ones. It also makes API-key upstreams first-class (classification, preflight, workspace header, usage reporting), fails over credential errors and upstream `401`/`429` to another upstream, and adds an opt-in request diagnostics log.

Read the upgrade notes before upgrading: the migrations are forward-only, so a binary downgrade needs a database backup.

### Added

- API-key upstreams are checked before they are saved. `POST /admin/v1/upstreams/preflight` checks a candidate key without storing it, `POST /admin/v1/upstreams/{id}/preflight` re-checks a stored key, `GET /admin/v1/upstreams/{id}/workspaces` lists the workspaces an org-scoped key can see, and `GET /admin/v1/upstreams/{id}/usage` returns the key's usage from storage with no outbound call. Create and key, workspace, or `base_url` updates run the same preflight. A rejected key returns a nested `{"error":{"code","message"}}` body with one of 16 remediation codes and stores nothing; `skip_preflight: true` saves a key unverified. For a custom `base_url`, preflight sends `GET /v1/models` and `POST /v1/messages/count_tokens` with the key to that host; gateways without those endpoints need `skip_preflight: true`. Sending `"api_key_value": ""` on update now returns `missing_api_key` instead of being ignored.
- cc-lb classifies API keys before use. Standard Console keys are accepted: workspace keys (`sk-ant-api03-…`) and identity-linked personal or service-account keys (`sk-ant-usr-…`), which act in every workspace and need a `workspace_id`. Admin keys (`sk-ant-admin…`), Enterprise management keys (`sk-ant-api01…`), and OAuth access tokens (`sk-ant-oat01…`) are rejected locally with `key_admin`, `key_enterprise_scoped`, and `key_oat`. Keys with spaces, line breaks, non-ASCII characters, or more than 512 bytes are rejected with `invalid_input`. Org-scoped keys need a `workspace_id` (`wrkspc_…`), which cc-lb sends as `anthropic-workspace-id` on every proxied request. These checks apply to every newly pasted `api_key_value`, even with `skip_preflight`.
- Upstream responses for checked API-key upstreams include `api_key_access`, the key's capability snapshot, and `key_hint`, a masked fragment such as `sk-ant-api03-...wxyz`. The key itself is still never returned. Preflight answers and API-key upstream create and update responses carry `Cache-Control: no-store`.
- The `api_key_usage_poll` scheduler job probes enabled API-key upstreams on `https://api.anthropic.com` whose usage-report capability is unknown, retries discovery after rate limiting, and periodically collects reports for readable org-scoped keys, every 300 seconds by default (disable with `scheduler.recurring_jobs.api_key_usage_poll.enabled = false`) (`scheduler.recurring_jobs.api_key_usage_poll`, `interval_secs` from 60 to 604800, `jitter_secs < interval_secs`), with at most two report requests per upstream per interval and a `cclb_scheduler_api_key_usage_poll_total{outcome}` metric. `/usage` labels each series `real` or `estimated`. Credits used are always a list-price estimate, a credit balance is never shown because Anthropic has no API for it, and a month summary reports the latest billing stop (out of credits, a spend limit, the tier cap, or a payment problem). Reported usage is pruned with request-log retention, never inside the current UTC month, and `cclb_scheduler_prune_rows_removed_total` gains `table="upstream_api_usage"`.
- Migrations SQLite `0096` and PostgreSQL `0133` add `upstream_spec_v1.workspace_id`, `upstream_api_key_details_v1`, and `upstream_api_usage_v1`. Existing API-key upstreams read as "not checked" until they are re-checked. Downgrading to an earlier release after these migrations is not supported.
- An opt-in request diagnostics log. With `observability.request_diagnostics_log = true` (`CC_LB_OBSERVABILITY__REQUEST_DIAGNOSTICS_LOG`), cc-lb writes one compact JSON line per stored request event to stdout, starting with `{"schema":"cc_lb.request_diagnostics.v1",`. The line carries the event's identifiers and its `cache_breakpoints`, `cache_control_message_indices`, `routing_trace`, `iterations`, and `internal_errors`. Lines are written after the row insert commits, bypass `observability.log_redaction` (producers already redact these values), and are not truncated. Renewal rows finalized after the assembler has stopped get no line; their diagnostic fields are empty and a backfill restores the count (see `docs/consistency-contract.md`).
- Top-level `request_event_strip_diagnostics` (`CC_LB_REQUEST_EVENT_STRIP_DIAGNOSTICS`, Helm `config.requestEventStripDiagnostics`) stores new request events without those five fields, leaving the diagnostics log as their only copy. It requires `observability.request_diagnostics_log = true`; validation rejects it otherwise. Both settings default to `false` and are fixed at startup.
- `cc-lb request-events export-diagnostics` writes diagnostics lines (`"source":"backfill"`) for stored rows, resumable by cursor, filterable by time range, and rate-limited; `--count-only` prints per-UTC-day stored row counts for reconciliation. `cc-lb request-events strip-diagnostics --until-seq N` removes the five fields from stored rows in batches, with `--dry-run`, row-rate and sleep throttles, and a Postgres WAL-size pause (`--max-wal-bytes`). Neither command migrates the database, and both refuse a schema that does not match the binary. The procedure is in `docs/runbook/request-diagnostics.md`.
- `cc_lb_request_diagnostics_lines_total{outcome}` counts diagnostics lines by `written`, `encode_error`, and `write_error`. Dropped lines increment `cc_lb_dropped_events_total` with `request_diagnostics_queue_full`, `request_diagnostics_strip_queue_full`, `request_diagnostics_strip_send_timeout`, `request_diagnostics_queue_closed`, `request_diagnostics_job_panic`, `request_diagnostics_worker_panic`, or `request_diagnostics_shutdown_timeout` (shutdown gave up on a stalled stdout after 2 seconds; the count includes every queued line and the line still in flight). A `request_diagnostics_strip_*` drop permanently loses that request's diagnostic fields.

### Changed

- New metrics `cc_lb_request_decisions_total{stage,outcome}` and `cc_lb_request_retry_attempts`. The `proxy.handle` span records retry count, per-attempt upstream timings, first body chunk and first content delta, `gen_ai.usage.*`, and the terminal outcome and duration. Admin requests get an `admin.request` span with the matched route template, and admin responses carry a `req_admin_<n>` request ID. The new diagnostics counter series are exported at zero even when the diagnostics log is off.
- The documentation site and README include admin console screenshots and a walkthrough video; the site runs Astro 7 and Starlight 0.42.
- Helm chart 0.1.1 always renders `request_event_strip_diagnostics`; use it only with an image of this release or newer.
- The website now presents setup and runtime control in one operator-focused flow, with GitHub star links and a dismissible support notice.
- The admin sidebar now includes a "Star on GitHub" link in expanded, collapsed, and mobile navigation.
- Contribution and support guides, structured issue forms, and a pull request checklist define the public contribution and documentation-parity workflow.
- Default-branch builds and a weekly GitHub-hosted workflow run OpenSSF Scorecard analysis.
- Public metadata sync and CI checks keep declared repository, site, chart, and package metadata aligned with `positioning.yml`.
- New server container releases include OCI build provenance and SPDX SBOM attestations.
- The documentation site builds before repository publication and deploys to Pages only from public `master`; a manual trigger supports the first deployment after IaC provisioning.
- Public-master documentation site builds can embed the configured Cloudflare Web Analytics beacon; pull request, fork, private, and non-master builds omit it.
- The admin consistency contract is documented in `docs/consistency-contract.md`. For each admin, scheduler, token-refresh, price-catalog, and request-event subsystem it lists what a successful response guarantees and how tests should wait for the asynchronous parts. ([#265](https://github.com/isac322/cc-lb/issues/265))
- **Behavior change:** the proxy now strips any client-supplied `anthropic-workspace-id` header from every upstream request. API-key upstreams send their configured workspace instead.
- Changing an API-key upstream's `base_url` does not require re-entering the key. An admin who can edit an upstream can therefore direct its stored key to any host they set. The change is audited with the old and new hosts, never the key, and the key is re-checked at the new host. Upstream `base_url` values must use `http` or `https` and must not contain credentials.
- Redundant indexes are dropped. Postgres: `request_events_v1_thread_ts` (0134), `upstream_subscription_quota_checkpoints_range_idx` and `upstream_subscription_quota_checkpoints_anchor_idx` (0135), and `request_events_v1_lower_model_list_order_idx` (0137). SQLite: `request_events_v1_thread_ts` (0097) and the two checkpoint indexes (0098). Existing indexes and the checkpoint primary key serve the same queries. Each Postgres drop uses a 1 s lock timeout; an operator may drop the indexes beforehand with `DROP INDEX CONCURRENTLY IF EXISTS`.
- Postgres keeps `request_events_v1.payload` on the default `STORAGE EXTENDED`: 0136 sets `STORAGE MAIN` and 0138 restores `EXTENDED`. Under `STORAGE MAIN` with the strip off, full 2–8 KB payloads stay in the heap and slow queries that scan it. The request diagnostics runbook instead adds an operator step that sets `STORAGE MAIN` once the strip is on in every pod; new and rewritten payloads are then compressed and kept inline unless they still exceed about 8 KB, so stripped payloads create no TOAST data.

### Removed

- **Breaking:** `cc_lb_requests_total{principal,upstream,model,status}`, `cc_lb_request_duration_seconds` and `cc_lb_sse_events_total{upstream,event_type}` are no longer exported. Use `cc_lb_requests_started_total{status}` (response headers observed) or `cc_lb_requests_completed_total{principal,upstream,model,status,…}` (terminal, attributed) instead of `cc_lb_requests_total`; `cc_lb_request_headers_duration_seconds` (unlabelled) or `cc_lb_request_completion_duration_seconds{upstream,model,status,…}` instead of `cc_lb_request_duration_seconds`; and the unlabelled `cc_lb_response_body_chunks_total` instead of `cc_lb_sse_events_total`. Update dashboards and alerts that use the old names.
- **Breaking:** the admin API no longer accepts `api_key_env` on upstream create or update. `anthropic_api_key` upstreams must supply the literal credential as `api_key_value`; the server no longer reads upstream API keys from its process environment, and the `conflicting_api_key` and `missing_api_key_env_value` error codes are gone with the field. The field is ignored like any other unknown property, so clients that still send `api_key_env` without `api_key_value` fail create requests with `missing_api_key`, and an update that carries only `api_key_env` succeeds without changing the stored key; key-rotation scripts must send `api_key_value`.

### Fixed

- API-key upstreams whose stored credential still uses the JSON-quoted encoding from before #848 (sealed under the upstream id) are now rejected like other undecryptable credentials. Before, the proxy sent the key with literal quotes. Now the upstream shows an apply error, re-check and the workspace list return `api_key_credential_decrypt_failed`, and the usage poller backs off without calling Anthropic. Set `api_key_value` again to repair the upstream.
- API-key preflight and Re-check now probe the same URLs the proxy sends traffic to. The proxy keeps only the scheme, host, and port of `base_url` and replaces any path with the request path, but the probes appended `v1/...` to the `base_url` path, so a `base_url` with a path prefix (with or without a trailing slash) was checked at a different URL than live traffic used and a key could be wrongly accepted or rejected.
- An API key stored before the paste-time key rules existed (longer than 512 bytes, or with an internal space) keeps working through admin edits. It still proxied, but Re-check, the workspace list, and any `base_url` or workspace update, even with `skip_preflight`, failed with `api_key_credential_decrypt_failed` because the stored key was re-validated as if it had just been pasted. Stored keys are now reused exactly as the proxy sends them; only a newly pasted `api_key_value` is held to the input rules.
- When an upstream (OAuth or API key) cannot serve a request, the request now moves to another upstream instead of failing: credential preparation or signing errors, an upstream `401` (after any token refresh), and an upstream `429` retry the same request on the next routed upstream, re-running the principal's filters over the remaining upstreams, across at most three upstreams; when a provider-matching API-key upstream remains, the final attempt is limited to API-key upstreams, so a principal bound to both kinds can now spend API-key credit after OAuth `429`s. `400`, `403`, `5xx`, `529`, and connection failures are still relayed unchanged, web-search-pinned requests stay on their account, and failovers are counted in `cc_lb_upstream_failover_total`. OAuth upstreams that need a reconnect, and upstreams whose credentials failed to load, are no longer selected, and the periodic reconciler now rebuilds the routing view when an OAuth account becomes reconnect-required.
- `/readyz` no longer takes the whole instance out of rotation because one enabled OAuth upstream has missing or undecryptable credentials. Readiness now requires at least one usable upstream (enabled, applied, and for OAuth, decryptable and not reconnect-required); a ready instance with a broken OAuth upstream answers `200` with `reason: "oauth_credentials_not_decryptable"`, and an instance whose only upstreams are unusable answers `503` with `no_ready_upstream`.
- A `401` on a long-lived OAuth credential during a proxied request now records the reconnect-required state, so routing and signing skip that account on later requests until it is reconnected instead of paying a failed round-trip on each one.
- The plugin author guide and documentation now reference the published `cc-lb-plugin-wire` 0.9 and `cc-lb-pdk-wasmtime` 0.2 dependencies required by the compatible Wasmtime PDK.
- Installation descriptions and supported upstream, storage, and plugin details are readable in the website's light theme.
- The plugin guides and SDK READMEs now show an accept-all filter that retains every input candidate, and document that omitted candidates are rejected.
- The warm-up emergency-stop guide now separates SQLite and PostgreSQL timestamp expressions.
- Terminal OpenTelemetry attributes are recorded in one subscriber update per span to reduce synchronous request-completion work. Attribute values, missing timings, measured zeros, and usage completeness are unchanged.
- OTLP transport runs on a dedicated runtime when configured, keeping exporter HTTP/2 work off proxy workers; terminal and stream telemetry attributes now use numeric OTLP values for representable integers while preserving exact overflow strings.
- Wasmtime now uses the 48.0.5 security patch for RUSTSEC-2026-0325, RUSTSEC-2026-0326, and RUSTSEC-2026-0327.
- The Apache-2.0 license text includes the canonical sentence preserving separate contribution agreements.
- The home page includes SoftwareSourceCode structured data alongside SoftwareApplication, matching the documentation pages.
- Creating an upstream through the admin API (`POST /admin/v1/upstreams` with an API key, or `POST /admin/v1/upstreams/from-oauth-draft`) now stores the upstream and its credential in one transaction on SQLite and PostgreSQL. A failed create no longer leaves an active upstream without its credential, and dynamic-view rebuilds and PostgreSQL change notifications never see a new upstream before its credential exists. ([#852](https://github.com/isac322/cc-lb/issues/852))
- Upstreams whose credentials fail apply-time validation (`ApplyStatus::Error`) are no longer routing candidates: the candidate builder now consults the upstream status snapshot, so a healthy sibling serves the request and a deployment whose upstreams all errored answers 503 `route_no_upstream_after_filter` instead of routing to the broken upstream and failing closed with 502. A request pinned to an errored upstream also gets 503 and is not failed over. ([#851](https://github.com/isac322/cc-lb/issues/851))
- Upstream streams that fail after cc-lb has parsed `message_stop`, such as a gzip body missing its trailer or a connection reset after the final event, are now accepted with a warning when cc-lb emits the SSE stream (response transformation, the affinity inspection gate, or transport errors on identity SSE passthrough). The client no longer receives an error frame; the stream completes normally and the row carries `upstream_stream_warning_type` and `upstream_stream_warning_message` instead of `upstream_error_type`, while existing refusal and context-window classifications are unchanged. Failures before `message_stop` stay fatal with `upstream_response_decode_error` or `upstream_response_body_error`, and compressed raw passthrough is unchanged: a mid-stream decode failure still produces a success row, a finish-time failure still produces a decode-error row, and neither emits an error frame. Rows whose upstream body ended abnormally (a transport error or a decode failure in mid-body or at finish, including accepted warnings) now record upstream diagnostics (`upstream_http_version`, `upstream_request_id`, `upstream_content_encoding`, `upstream_content_length`, `upstream_body_bytes`, `upstream_body_end`, and transport error details), and failed rows also keep `stream_message_stop_ms`. Accepted gzip streams were fully parsed as SSE but their checksum is not verified; see the observability guide. ([#663](https://github.com/isac322/cc-lb/issues/663))
- Prompt-cache warm matching again ignores observations recorded by a different prefix-size estimator — the provenance check was dropped in #890 — now enforced by decoding persisted sizes into a typed `PrefixBytes` unit that accepts only the current `token_estimate_source`. Routing numbers, stored columns, and JSON/plugin wire field names are unchanged. ([#766](https://github.com/isac322/cc-lb/issues/766))
- Request metrics now carry real attribution. New `cc_lb_requests_completed_total` carries `principal`, `upstream`, `model`, and exact `status` labels, and new `cc_lb_request_completion_duration_seconds` carries `upstream`, `model`, and `status` (no `principal`, to bound histogram cardinality); both are recorded once per request by the lifecycle event logger, and an attribution stage the request never reached is labelled `none`. `cc_lb_stream_terminations_total` gains `upstream` and `model`. The trace-layer metrics `cc_lb_requests_started_total`, `cc_lb_request_headers_duration_seconds`, and `cc_lb_response_body_chunks_total` no longer export placeholder `principal`/`upstream`/`model` labels that were always `"unknown"`, and startup no longer pre-registers placeholder `"unknown"` series. The metric registry now includes every Prometheus definition group plus `cc_lb_lifecycle_events_total`, `cc_lb_limit_reservation_ttl_evicted_total`, `cc_lb_request_stage_duration_seconds`, `cc_lb_routing_tier_selections_total`, `cc_lb_request_body_size_bytes`, and `cc_lb_request_unaccounted_duration_seconds`, each with a declared label contract checked against the rendered `/metrics` output. Dashboards that filtered on `upstream="unknown"` for these metrics must drop that selector. ([#850](https://github.com/isac322/cc-lb/issues/850))
- After an admin mutation commits, its audit write and dynamic-view rebuild run independently of request cancellation, so a client disconnect no longer abandons them. When the audit write fails after a routing change, the serving replica now attempts a view rebuild before returning the unchanged `500 audit_write_failed`, and SQLite now answers a stale revision on a live principal with `409 stale_revision` and `current_revision` (previously `409 storage_conflict`), like PostgreSQL. Upstream writes and the plugin registry label update now read their returned record inside the write transaction on SQLite and PostgreSQL, so a reload failure rolls the change back instead of returning an error for a committed change. PostgreSQL principal create, update, and enable/disable now send their change notification inside the write transaction, so it is delivered on commit and a notification failure rolls the write back.
- `PATCH /admin/v1/plugins/registry/{id}` and `POST /admin/v1/plugins/wasm/gc` now write admin audit rows (`plugin_registry_label_update(id=…)` and one `plugin_wasm_gc(removed=N)` summary row, also when nothing was removed).
- Dynamic-view rebuilds within one process are now serialized across admin mutations, change notifications, and reconcile passes, so under normal operation an admin response's `x-cc-lb-generation` names a view built after the mutation committed. Each view's revision hash is now sampled before its contents, so a view built from older contents no longer hides that drift, and a later successful reconcile pass rebuilds it.
- Each reconcile pass now attempts to refresh the subscription-quota cache from storage independently of the view hash, so observations missed by a lost change notification are picked up on the next successful periodic read. This periodic refresh applies a stored observation when it is strictly newer than the cached one, or when its timestamp is equal and nothing else replaced that cached observation while storage was being read. An equal-timestamp observation persisted by another replica whose notification was lost is therefore recovered, while a read that raced a local or notified observation cannot restore older content. The reconcile interval and jitter are a schedule, not a recovery deadline.
- Graceful shutdown now waits for the shutdown hooks to finish before the process exits. Before, the serve loop could return as soon as the proxy listener stopped, and the runtime shutdown cut off hooks still running, such as the request-event assembler's final flush, the diagnostics drain, the request logger, and pricing. Stored request-event rows and queued diagnostics lines could be lost on a normal rolling restart. The wait is bounded at 15 seconds after the listener stops; past it, cc-lb logs a warning and exits. ([#948](https://github.com/isac322/cc-lb/issues/948))

### Upgrade notes

- With `request_event_strip_diagnostics = true`, admin API event detail, delta, and stream final payloads omit `cache_breakpoints`, `cache_control_message_indices`, `routing_trace`, `iterations`, and `internal_errors`, as do rows rewritten by `strip-diagnostics`. The setting is opt-in; the default keeps the current payloads.
- Postgres migrations 0134 to 0138 and SQLite migrations 0097 and 0098 make a binary downgrade impossible: an older binary fails at startup with `VersionMissing`. Roll back by fixing forward. Avoid a manual `VACUUM` on `request_events_v1` or `upstream_subscription_quota_checkpoints_v1` during the rollout, because it holds the lock the migrations wait for and new pods fail to start until it ends. The same applies to autovacuum (including anti-wraparound vacuum) and to any query holding a lock on these tables for more than 1 s; check `pg_stat_activity` before rolling out. Pre-dropping the indexes with `DROP INDEX CONCURRENTLY IF EXISTS` does not avoid the brief ACCESS EXCLUSIVE locks of 0136 and 0138, which only change `payload` storage in the catalog.
- Check scripts and dashboards against the two **Breaking** entries under Removed: upstream create/update calls that use `api_key_env`, and queries on `cc_lb_requests_total`, `cc_lb_request_duration_seconds` or `cc_lb_sse_events_total`.

## [1.0.1] - 2026-10-02

### Removed

- The admin dashboard no longer shows the Unified account-restriction envelope: it has no quota row, chart series, legend entry or reset fact anywhere, and the web app no longer requests `unified` window data. This is presentation-only — the backend still parses the provider's unified rate-limit headers, stores the window, reports it in admin API payloads, and keeps using it for subscription-preference overage routing.

### Changed

- Shared non-Logs time controls persist the selected `1h`, `6h`, `24h` or `7d` preset in local storage, default to `7d`, and update other mounted consumers; Logs keeps its independent `All` default.
- Model filtering is case-insensitive and accepts an optional leading `claude-`: `sonnet` matches both `claude-sonnet-4-5` and model IDs such as `claude-3-5-sonnet-…`, while live, retained and historical rows use the same match.
- Warm-up status, last-run details, history counts and outcome filters now use explicit tones: success is green, transient failure is warning, permanent failure is danger, and skipped or idle states are neutral.
- Live indicators now use the shared semantic status colors: Admin connection and request-feed `Live` are green, while pending warm-up remains the accent `live` tone.
- Live tail status moved out of the shared request table and into each page's heading: Overview's Latest requests shows it at the start of the subtitle, the upstream and principal Recent requests sections show it beside their titles, and Logs keeps its single toolbar Live tail control.
- HTTP status codes in request details, the audit list and drawer, and warm-up history are colored by class: 2xx green, 4xx warning, 500 and above danger, and other or missing codes neutral. The request table's Status cell keeps coloring the request outcome, so a 200 that ended with an error code still reads as danger there.
- Request-table costs stay right-aligned without a latest-value shadow, plugin pages remove the redundant explanatory copy, and upstream renaming uses an inline borderless title editor.
- Shared request feeds bound history outside Logs: Overview and the entity-scoped feeds retain at most 500 rows, revealing them 50 at a time in a bounded scroll slot and fetching an older cursor page only when the retained rows run out, while live arrivals keep the newest rows and drop the oldest past the cap. Logs keeps its 50-row paged history with cursor Next for older pages.
- Top-principal cost bars share a common left edge and scale to the largest cost in the full result set, with fixed two-decimal values and exact details; cache-hit thresholds, token unit colors, and positive-only cost breakdowns match the request views.
- Quota severity is now pace-relative and gap-only: usage running 10+ points ahead of even pace warns and 30+ points turns danger, while windows with no pace reading stay neutral at any figure and the old absolute 80/90/95 thresholds are gone. Quota history charts no longer draw the 95% danger line or its legend entry, and the upstreams list's needs-attention quota boundary follows the same gap rule.

### Fixed

- Terminal OAuth refresh failures (`400 invalid_grant`, `401`, or an expired refresh token) now latch reconnect-required state across scheduled, watchdog, and lazy refresh paths until credential replacement or reconnect; transient network, `5xx`, and non-terminal `400` failures still retry.
- Disabled OAuth upstreams remain visible with reconnect notices, and quota rows hide extra-usage budgets that are switched off or have no positive monthly limit.
- Dashboard history regression tests isolate repeated row presentation from paging and live-row anchoring; real-table checks cover the Overview feed's 500-row scroll cap with live arrivals trimming the oldest rows, and Logs' 50-row pages with live-cursor movement.

## [1.0.0] - 2026-09-30

cc-lb 1.0.0 is the first stable release and marks the contract boundary: the versioned admin API (`/admin/v1/…`), the CLI, the configuration format, the Prometheus metrics and the `filter`/`shape` plugin slots are now the supported surface, and later breaking changes to them will come in a new major version. Getting there meant a final round of removals: the compatibility aliases, legacy data formats and dead schema left behind by earlier cutovers (#890), the Wasm observability plugin slot (#885), and the quota analysis endpoint (#883). This release also ships a redesigned admin dashboard with a new brand and colour scheme (#883).

Read the upgrade notes before upgrading: the migrations drop columns and tables, so every replica must be stopped first and a backup is the only way back.

### Upgrade notes

1. **Back up the database first.** The migrations drop columns and tables and cannot be reversed. Rolling back to 0.8.x is possible only by restoring a backup taken before the upgrade; without one there is no rollback.
2. **Stop every running replica before the first upgraded one starts.** Earlier builds still write the dropped columns and tables, so an old replica running next to a migrated database fails its request-event, audit and config-history writes. With the Helm chart, a PostgreSQL deployment defaults to `RollingUpdate`; set `updateStrategy.type: Recreate` for this upgrade or scale to zero first. (#890)
3. **On SQLite, plan for a slow first start.** Migration 0093 rebuilds `request_events_v1` once to drop its dead columns. With about a million request events (5 GB) the first start took about 2.5 minutes in a rehearsal and needed free disk for a second copy of the table plus its WAL; the file keeps that space until `VACUUM`. With the Helm chart, raise `probes.startup.failureThreshold` for this upgrade so the startup probe does not restart the pod mid-migration. PostgreSQL migrations 0129–0132 took under 3 seconds on the same volume. (#890)
4. **Check callers against the breaking changes below**, in particular scripts that use unversioned `/admin/…` paths, disabled API keys, observability-hook plugins, or the removed metrics.

### Breaking changes

- The admin endpoint `GET /admin/v1/subscription-quotas/analysis` (and its unversioned alias `/admin/subscription-quotas/analysis`) has been removed, along with its burn-rate, projected-burn, deficit, and ETA estimates. The admin dashboard no longer calls it. Scripts that queried it now receive 404; use `/admin/v1/subscription-quotas/series` for quota history and `/admin/v1/subscription-quotas/aggregate` for current pool state. (#883)
- The Wasm observability plugin slot has been removed. `slot_kind=observe` uploads and `ObservabilityHook` plugin-chain slots are now rejected as unknown, existing observability-hook chain entries are deleted on migration, and the unused `sse_per_event`, `batched_events_per_flush`, and `batched_flush_ms` plugin-chain fields are gone. Plugins can target only the `filter` and `shape` slots; the `cc_lb_observe` export, `ObserveEvent`, and `HookKind::Observe` no longer exist in the plugin wire, PDK, runtime, and conformance crates. (#885)
- Request events no longer carry `observability_post_ms`, which measured the removed observability-hook fan-out and has always been empty since that fan-out moved off the response path. The field is gone from the admin request-event APIs, and SQLite drops the `request_events_v1.list_observability_post_ms` column on migration. (#885)
- Unversioned admin API aliases have been removed. Use the `/admin/v1/…` path instead of `/admin/audit`, `/admin/usage`, `/admin/dashboard/summary`, `/admin/dashboard/usage`, `/admin/events/{recent,stream,delta,histogram}` and `/admin/subscription-quotas/{latest,series,aggregate,pool-history}`. The principal usage and limits endpoints (`/admin/principals/{id}/{usage,limits}` and their `/admin/v1` forms) are gone; nothing in the dashboard called them. The unversioned per-key routes under `/admin/principals/{id}/keys/{key_id}` (get, `revoke`, `disable`, `enable`, `usage`) are gone as well; list, issue and revoke keys through `/admin/v1/principals/{id}/keys`. (#890)
- Managed API keys can no longer be disabled; only active and revoked remain. The migration (SQLite 0095, PostgreSQL 0132) revokes any key still marked disabled, so such a key now gets 401 instead of 403, and `GET /admin/v1/principals/{id}/keys?status=disabled` returns 400. (#890)
- Admin API inputs no longer accept legacy spellings: Wasm uploads ignore the removed `slot_kind` and `name` form fields (slots come from the module's exports), plugin-chain `slot` values must be snake_case (`router`, `shape`), warmup-attempt lists filter by `status` only (the `outcome` alias is gone), and principal cache-keepalive cursors without a horizon tag are rejected with 400. (#890)
- `cc-lb config validate` no longer takes `--data-dir`, and config editor responses no longer include `restart_required`. (#890)
- Request events no longer carry `upstream`, `limit_reconcile_ms`, `lineage_would_have_predicted_read_tokens` or `lineage_would_have_picked_upstream_id`, and the subscription-preference stage of their routing trace no longer carries `previous_tier` or `incumbent_upstream_id`. The `upstream` query parameter on the admin events list, histogram, stream and delta endpoints is ignored instead of filtering, and request details no longer show the provider label ("Anthropic") next to the upstream name. Latency views show a single Finalize stage, and token views read `cache_creation_input_tokens_5m`/`_1h` directly. (#890, #894)
- `GET /admin/v1/audit` entries no longer include `kind`; read `admin_action`, which carried the same value. (#890, #894)
- These metrics are no longer registered: `cclb_price_catalog_refresh_failures_total`, `cclb_price_catalog_validation_failures_total`, `cclb_usage_writer_dropped_total`, `cclb_limit_state_writer_dropped_total`, `cclb_streaming_usage_missing_total`, `cc_lb_quota_active_principals_total`, `cc_lb_quota_rejected_total` and `cc_lb_cache_keepalive_llm_latency_seconds`. Keep-alive cancellations report only `user_turn_detected` and `snapshot_too_large`. (#890)
- Data written in pre-cutover formats is no longer read: API-key upstream secrets encrypted before #848, SSE frames that only parse line by line, OMP session markers without JSON metadata, and scheduler jobs queued under the `o_auth_*` names or the retired `quota_gc` cron (queued rows are purged on migration). Per-principal cost views count UUID principals and events without a principal (as `unknown`); request events whose `principal_id` is some other string, which current builds never write, are no longer normalized into those views. (#890)

### Removed

- Legacy compatibility code, fallbacks and dead code left behind by earlier cutovers: the unused router-plugin slot (`RouterPlugin`, `global_router`), the unused `cc-lb-dialect-anthropic` crate, the plugin blob repository, redb-era storage record formats and contract-version checks, the warmup-loop helpers, and the Bedrock/Vertex and Extism leftovers. (#890)
- Plugin SDK aliases and helpers the host no longer uses: the `SlotKind` alias (use `HookKind`), `#[derive(WireSchema)]` (hook wire types get their fingerprints from `cc-lb-plugin-wire`), `WasmtimeRuntime::admit_wasm(kind, bytes)`, and `ConformanceSuite::assert_static_admission`. The published plugin crates take a major version bump at the next release; see their changelogs. (#890)
- Schema that no current code reads or writes. PostgreSQL migration 0130 drops `killswitch_v1`, `quotas_by_principal_v1`, `principal_limit_states_v1`, `plugin_registry*` and 26 insert-only `request_events_v1` columns (their values stay in the payload JSON), plus stale columns, indexes and the cost-component compatibility trigger. SQLite migration 0093 does the same for its schema. Scheduler migration 0010 drops `anthropic_compat_etags.etag`. (#890)
- Schema follow-ups: SQLite migration 0094 adds `principals_v1_name_idx` so the name-ordered principal list uses an index instead of sorting the table, and PostgreSQL migration 0131 drops `upstream_spec_v1_name_idx`, which no query used. (#890)

### Added

- A brand asset kit now lives in `assets/brand/`: the let-gate mark as SVG originals (dark, light, mono and currentColor variants plus a 16px-snapped small-size version), app-icon and maskable tiles with PNG renders, wordmark and lockup compositions, a README hero, a social preview image, and the favicon set (`favicon.svg`, `favicon.ico`, `apple-touch-icon.png`) now wired into the admin dashboard. (#883)

### Changed

- **Admin dashboard redesign.** The brand mark is now the let-gate — two squared bracket "c" shapes forming a gate with one accent lane through it — replacing the old 240° dial in the sidebar, the top bar and the sign-in frame. (#883)
- The admin dashboard uses a new neutral graphite colour scheme in both Night and Day. Colour now comes from data (charts, meters, session and request-kind chips). Controls such as the primary button, the on switch and the focus ring are neutral silver (Night) or ink (Day), and session chips cycle through nine hues instead of seven. (#883)
- The Docs link at the foot of the dashboard sidebar has been removed until a dedicated documentation page exists. (#883)
- Real-client, soak, load, musl and TLS diagnostics now use `target/test-evidence/<suite>/` instead of `.omo/evidence/`. Playwright screenshots and attachments use per-test output paths, and Rust tests no longer write unused agent evidence files. CI artifact names no longer contain agent task numbers. Artifact retention is 7 days for final reports and Docker build records, and 1 day for intermediate coverage files. Existing stored artifacts require separate cleanup; GitHub may take time to recalculate the available storage.

### Fixed

- Dragging across the Logs histogram to pick a time range no longer leaves trailing afterimages or flickers. The selection, its handles and the time hint now move together with the pointer. (#883)
- Releasing a drag on the Logs histogram no longer blanks the bars for a moment, which left the selection alone on an empty strip. The histogram now keeps its data when a range is selected instead of refetching it. (#883)
- Latency breakdown colours are now easy to tell apart. The responsibility segments in the request log table, its hover breakdown and the request detail sheet were three near-identical blue-teals (Downstream, cc-lb and Upstream wait); they are now magenta, blue, lime and teal, differing in lightness as well as hue so they stay distinct under colour-vision deficiency. In the detail sheet's request timeline, the ten or so internal setup stages no longer share a barely changing shade of one blue: each takes a distinct lightness and hue step, so neighbouring segments stand apart. (#893)
- The PostgreSQL connection-pool gauges `cc_lb_sqlx_pool_size`, `cc_lb_sqlx_pool_idle` and `cc_lb_sqlx_pool_in_use` now report the live pool with `store="postgres"`, sampled at startup and once per second; previously only SQLite deployments recorded them. (#865)

## [0.8.1] - 2026-09-26

### Fixed

- Subscription routing no longer treats an approaching five-hour reset as a reason to pull traffic toward an account that is already at or ahead of its weekly pace. Previously the five-hour window was scored as an independent use-it-or-lose-it deadline, so near every five-hour reset such accounts took new requests from accounts that could still lose unused weekly quota, and prompt-cache affinity then kept those conversations there. Five-hour pressure now counts only while leaving the current window unused could actually forfeit weekly quota. If the five-hour or shared weekly quota data is stale or missing, routing behaves as before; a model-specific weekly window can keep the pressure but never removes it on its own. ([#878](https://github.com/isac322/cc-lb/pull/878), [ADR 0013](https://github.com/isac322/cc-lb/blob/master/docs/adr/0013-weekly-pace-gate-for-five-hour-pressure.md))

### Changed

- Routing traces now report the within-tier selection formula as `cost-first-v2` (previously `cost-first-v1`). Among candidates with equal effective urgency, the raw five-hour pressure is used as the next tiebreak, so refill-order spreading between otherwise equal accounts is preserved. Dashboards or alerts that match on the formula version string should be updated; the bundled `deploy/alerts/routing-anomaly.yml` already is.

### Upgrade notes

- Upgrading from 0.8.0 requires only a restart: no new configuration keys and no database migrations. Rolling back to 0.8.0 is safe.

## [0.8.0] - 2026-09-26

### Changed

- Adding an upstream and connecting a Claude account now share one step-by-step dialog in the admin dashboard. "New upstream" starts by choosing a Claude subscription or an Anthropic API key and continues in the same window. Connect and Reconnect on an OAuth upstream open that dialog at the sign-in step, from the detail page, the reconnect notice, the Overview summary, and `?action=` deep links. The previous separate create and reconnect windows are gone. ([#867](https://github.com/isac322/cc-lb/pull/867))
- The Claude sign-in button is now a plain link prepared in advance, so browsers no longer block it as a popup. The code field accepts the value Claude shows (`code#state`), the bare code, or the whole callback address. It flags a code copied from an older sign-in and submits as soon as a valid value is pasted. A countdown shows the 15-minute sign-in window, with a one-click new link once it expires, and the internal state token is no longer displayed.
- Reconnect shows which Claude account to sign in with, then reports whether the same account came back. If a different account was connected, the dialog shows the before and after accounts. The message after a fallback to a renewing credential now explains that the connection works and renews itself.
- Claude sign-in failures are shown in the dialog next to the code field instead of in a separate error toast.
- The compatibility store now tracks the Claude Code `stable` and `latest` release channels independently. Usage polling and its account-identity lookup identify as `latest`, falling back to `2.1.282` until the first refresh; other metadata requests and coupon claims keep using `stable`. ([#866](https://github.com/isac322/cc-lb/pull/866))
- The daily compatibility job refreshes both channels concurrently from the official Claude Code release endpoint, falling back to the matching npm dist-tag. A channel whose refresh fails keeps its last successful value without affecting the other.

### Fixed

- The Admin Logs `errors` filter now paginates over matching requests: HTTP statuses of 400 or higher and abnormally completed requests with an `error_code` are selected before the page limit, so older errors are no longer hidden behind pages of successful requests and the row range stays valid. The live tail still applies this filter in the browser, so a request whose upstream status is corrected by a retry (for example 401 followed by 200) leaves the list immediately. ([#862](https://github.com/isac322/cc-lb/issues/862), [#864](https://github.com/isac322/cc-lb/pull/864))

### Upgrade notes

- Upgrading from 0.7.0 requires only a restart: no new configuration keys and no database migrations. The `latest` channel value is stored in the existing compatibility table and appears after the next daily compatibility refresh; until then usage polling uses the `2.1.282` fallback.
- Rollback caution: compatibility-refresh jobs queued by 0.8.0 cover all channels in one payload, which 0.7.0 and older workers cannot decode. Jobs queued by earlier releases remain readable by 0.8.0.

## [0.7.0] - 2026-09-25

### Added

- Anthropic OAuth upstreams now support Anthropic's subscription limit-reset coupons. The periodic quota poll collects coupon status in the same provider request as quota windows and extra usage, and `GET /admin/v1/upstreams/{id}/limit-resets` serves that stored snapshot without contacting the provider. A coupon is reported only while the snapshot is fresh and bound to the current credential and account; before the first observation or after a credential change, the API reports no coupon rather than a possibly-consumed one. ([#857](https://github.com/isac322/cc-lb/pull/857), [#858](https://github.com/isac322/cc-lb/pull/858))
- The upstream detail page gains a "Reset quota" action, and the upstream list a coupon badge that highlights a coupon nearing expiry or a cleared window observed at its limit. The confirmation dialog lists each active coupon's remaining uses, the limits it clears, and its expiry, alongside provider blocking reasons and account cooldowns, and warns when the account is not at its limit; nothing is consumed until the operator confirms. Eligibility, cooldowns, and expiry are entirely provider-controlled — cc-lb caches the polled snapshot and invents no eligibility of its own.
- Confirming re-verifies the live OAuth account and organization, then dispatches exactly one reset request. Claims are serialized per upstream across replicas, and a successful reset queues a fresh usage poll so quota and coupon state reconcile.
- A claim is never retried, and an unknown outcome is never reported as failure: a timeout, cancellation, mid-flight transport failure, unreadable success body, or provider 5xx returns `claim_outcome_unknown` (504), because the provider may already have consumed the grant. A provider 4xx is a definite rejection and a connect failure means the request was never sent; only those are reported as definite outcomes. The dashboard keeps a "Reset result not confirmed" record until the operator dismisses it or the account changes, and each claim attempt is audited with its request ID. After an unknown outcome, check the account's usage (for example at claude.ai/settings/usage) before taking further action; nothing resubmits automatically.

### Changed

- Quota polling now identifies itself with the stored Claude Code client version on usage and profile requests, so the provider reports eligible reset coupons instead of rejecting the client surface. ([#858](https://github.com/isac322/cc-lb/pull/858))
- A claim interrupted before its outcome is recorded — cancelled, or its bookkeeping write lost — is reconciled by usage polling from a fresh provider observation; recovery never repeats the reset request.

### Upgrade notes

- Upgrading from 0.6.0 requires only a restart: no new configuration keys and no database migrations. Coupons appear after the next quota poll; until the first observation the dashboard reports no current coupon data.

## [0.6.0] - 2026-09-22

### Breaking changes

- `prompt_cache_shadow.refresh_debounce_secs` and `prompt_cache_shadow.max_live_entries_per_partition` have been removed; configuration files containing them fail to load. Prompt cache observations are now read directly from the shared observation store rather than a pod-local cache, so the debounce window and per-partition entry ceiling no longer exist. `prompt_cache_shadow.grace_margin_secs` is unchanged.
- For `anthropic_api_key` upstreams, a credential supplied by the downstream client is no longer forwarded to the upstream in any header. The upstream receives only the operator-configured key, mirroring how OAuth upstreams already replace `x-api-key` with their own bearer token. A deployment that relied on passing a client-supplied `Authorization` header through cc-lb to an authenticating gateway named in `base_url` must move that gateway in front of cc-lb instead.
- Request-log rows now carry new `ingress`, `storage`, and `invalid_input` diagnostic values. Rows written by earlier releases remain readable, but a binary from an earlier release may fail to decode rows written by this one.

### Added

- Connecting an Anthropic OAuth upstream now always requests a 365-day long-lived credential; there is no mode to choose. The request is not a guarantee: the stored expiry always reflects the lifetime Anthropic actually returned, never the requested value. If Anthropic refuses the year-long expiry outright, or accepts the exchange but grants a materially shorter lifetime that does not outlive the refresh-token window, the connect flow keeps the credential refreshable instead of marking it long-lived, so the upstream cannot silently expire with no way to renew; the response reports which fallback occurred. A long-lived credential is never refreshed: reauthorization is needed once the granted lifetime elapses — about once a year when Anthropic grants the full 365 days — instead of about every 30 days. Long-lived credentials remain fully managed otherwise: quota polling, warm-up seeding, automatic subscription-metadata refresh, and authentication-failure reporting apply exactly as they do for refreshing credentials. Existing upstreams keep their current behaviour.

### Changed

- The default `oauth.anthropic.scopes` is now `["user:profile", "user:inference"]`; `org:create_api_key` was removed because Anthropic only grants year-long access tokens for inference-only scopes. Operators who explicitly configured `org:create_api_key` keep that setting, but their connections fall back to refreshing mode with `fallback_reason: "scope_rejected"`, and cc-lb reports that reason.
- Request Log tables now default to `/v1/messages` requests. The Logs page filters by Messages, Token count, Models, Files, Other proxy requests, Renewals, or Unclassified, and a status filter can narrow the table to rows with a recorded error, including errors on delivered 2xx responses. Overview and principal/upstream previews show Messages only. Row contents and the set of recorded requests are unchanged.
- New request logs retain endpoint-category metadata for consistent history and live filtering. Existing logs without that metadata remain available under Unclassified on the Logs page; existing renewal logs remain under Renewals.
- Overview and Upstreams now surface OAuth reconnect guidance for known refresh-token expiry and failed renewal, with direct Connect/Reconnect actions. For a standard refreshing credential, warnings begin three days before a known deadline and routine access-token expiry does not trigger a warning while refresh remains available. A long-lived credential has no meaningful refresh deadline, so its guidance is driven by the access token instead and begins two weeks before it expires. Disabled upstreams are excluded from global attention counts.
- Upstreams shows which credential mode an OAuth upstream uses. For a long-lived credential the stored refresh token is listed as retained but unused, and no refresh-token expiry warning is shown.
- Authentication now runs on request headers before the body is buffered or parsed, so a request with a missing or invalid credential is rejected without buffering or parsing its body. A rejected credential produces exactly one request-log row; requests that never reach authentication — router 404/405 fallbacks, drain rejections, and pre-handler timeouts — produce none.
- Build toolchain, container base images, CI tooling, and Cargo dependencies were refreshed to current releases (Rust 1.98.1, wasmtime 48.0.2). No runtime behavior change is intended.

### Fixed

- Long-lived OAuth upstreams were excluded from the periodic OAuth usage poll, so their subscription quota was never refreshed. They are polled again.
- Newly connected long-lived OAuth upstreams with warm-up enabled did not receive their connect-time warm-up bootstrap task. They do again.
- A long-lived OAuth upstream whose credential was rejected by Anthropic kept showing as connected until the token expired, up to a year later. The periodic usage poll now records the rejection and the upstream surfaces a reconnect prompt.
- Request logs retain redacted internal failure reasons for authentication, ingress, routing, signing, transport, and storage failures. Failed connections retain measured DNS/connect timings and distinguish DNS, TCP, TLS, and timeout causes. Upstream HTTP error parsing accepts partial `error.type`/`error.code` and `error.message` fields without changing forwarded responses or SSE error semantics.
- Abnormal upstream stops — a refusal or a context-window rejection reported as a streaming stop reason — are now recorded as upstream errors on the request-log row even when the client still receives HTTP 200; the forwarded response bytes are unchanged.
- Graceful shutdown now holds each request's drain guard until its response body finishes relaying, and drains the request-log pipeline within a bounded grace window before exit. Row-bearing events that hit a full assembler channel are retried by bounded overflow tasks instead of being dropped.
- Prompt-cache routing reads a request-scoped shared-store snapshot, and out-of-order observation writes cannot shorten a committed expiry or replace its metadata with older data. Streaming observations are submitted when `message_start` usage arrives; response delivery never waits for their commit. Store lookup failures disable cache affinity for that decision without failing the request.
- `anthropic_api_key` upstreams now sign upstream requests with the credential configured as `api_key_value` or `api_key_env`, which was previously validated, encrypted, and stored but never used. Credentials written by earlier versions continue to work unchanged, in either historical storage form, with no operator action and no re-entry of keys. A credential that cannot be resolved fails the request with a gateway error and is reported through the upstream's apply status; it never falls back to a client-supplied key.

## [0.5.0] - 2026-09-20

### Breaking changes

- Runtime entities are now managed exclusively in the database through the Admin API and dashboard. Legacy bootstrap configuration and unauthenticated downstream mode have been removed, and unknown configuration fields now prevent startup.
- Update configuration before restarting: move `[tls]` to `[listener.tls]`, `[api_keys.price_catalog]` to `[price_catalog]`, `api_keys.usage_retention_days` to top-level `request_event_retention_days`, and `aead.oauth_aead_key_env` to `aead.key_env`. Remove obsolete `[api_keys]`, `[downstream_auth]`, `[dns]`, `[egress]`, and `lifecycle_*` sections, including empty tables left after moving their settings. Removed nested options include `listener.unix_socket`, `body.per_route_overrides`, `timeouts.request_header_secs`, `timeouts.request_body_chunk_secs`, `timeouts.idle_secs`, `scheduler.retry_classes`, `scheduler.idempotency`, `scheduler.staleness`, `scheduler.pgbouncer_transaction_mode`, `observability.prometheus_endpoint`, `cluster.token_env_optional`, `storage.storage_path`, `runtime.wasmtime.plugin_failure_policy`, `price_catalog.refresh_interval`, and `prompt_cache_shadow.enabled`; the Wasmtime `on_demand` allocation strategy is also no longer accepted.
- Admin access now requires an explicit provider in `[[admin.auth.providers]]` or `CC_LB_ADMIN_AUTH_PROVIDERS_JSON`. For an existing token, configure `kind = "static_token"`, an `id`, and `token_env = "CC_LB_ADMIN_TOKEN"` (or your existing variable). Remove the old `admin.token_env` and `admin.token` fields. Setting `CC_LB_ADMIN_TOKEN` alone no longer enables admin access.
- Process settings are fixed at startup. Settings saves write the configuration file and require a restart; SIGHUP only reloads TLS certificates and keys. The former configuration apply/diff endpoints have been removed.
- Database migrations permanently reduce stored configuration history to revision and application-time metadata, removing previous configuration payloads that could contain secrets. Preserve any configuration snapshots needed for recovery securely before upgrading.
- Legacy credential APIs and the Credentials page have been removed. Use Upstreams for provider credentials and Principals for managed client keys. Database migrations drop the obsolete credential tables; back up the database and migrate any remaining legacy credentials before upgrading.
- Obsolete admin status and killswitch endpoints have been removed. The retained `GET /admin/v1/status` response no longer includes `principals`, `plugin_chain_summary`, `killswitch`, `last_reload_status`, or `restart_required_changes`.

### Added

- Admin authentication supports provider-neutral identities with static-token and Cloudflare Access providers, with synchronous security auditing.
- Request Logs expose latency attribution across downstream I/O, cc-lb processing, upstream networking, upstream wait, and unattributed time.

### Fixed

- Cache Keepalive summary, list, and detail reads now use bounded storage queries and targeted detail lookup instead of materializing unrelated historical decisions, while preserving ordering, pricing, pagination, and selected-row error mappings.
- Cache Keepalive 24-hour and 7-day cursors now retain the first page's time-window anchor, so pagination remains valid while the server clock advances.
- PostgreSQL migrations no longer share version `0121` between the API-key concurrency-hold table and the audit principal read-order index, so a fresh database applies the full set instead of aborting on a duplicate `_sqlx_migrations` key.
- PostgreSQL Settings drafts now accept updates at the current revision, including draft cleanup after file saves and invalid-draft expiry, while still rejecting stale revisions.
- PostgreSQL replicas now share concurrent request holds, routing-cache invalidation, WASM upload limits, and OAuth PKCE handshakes.
- Audit queries apply the admin-only filter before limiting results and use read-order indexes.
- Admin APIs now accept empty managed-key labels, return invalid inputs as 400 Bad Request, allow clearing upstream base URL overrides, and include base URLs in OAuth draft responses.
- Admin Web prevents duplicate inline-name saves, keeps plugin deletion available during upload garbage collection, handles cascade-deletion query cleanup and dialog back-navigation, and refreshes terminal routing strategy after principal changes.

## [0.4.9] - 2026-09-11

### Changed

- Prompt-cache setup now sizes prefix boundaries by serialized JSON byte length instead of running full o200k BPE tokenization on the request path, restricting local BPE to ambiguous threshold bands inside a bounded blocking executor.
- Unused prompt-cache token drift subscriber and observation columns have been removed.

### Fixed

- Request latency tracking now accounts for complete end-to-end request durations and preserves lifecycle timing metrics across errored and aborted response streams.

## [0.4.8] - 2026-09-09

### Fixed

- Proxy relays now terminate after upstream body errors instead of continuing to stream a broken response.
- Completion observers no longer run on the response hot path, so they cannot stall or cancel a fully delivered stream.

## [0.4.7] - 2026-09-09

### Added

- Request Logs now expose eight disjoint setup timings across JSON parsing, prompt-cache analysis, tokenization, and signer preparation. New rows show the measured stages and residual setup separately while historical rows retain the existing aggregate fallback.
- Upstream-affinity retention is configurable with `[upstream_affinity] ttl_days = 90` or `CC_LB_UPSTREAM_AFFINITY__TTL_DAYS`. Positive values take effect after restart and also apply to existing mappings with no explicit expiry. Bindings expire after the configured time since their last successful bind, without writes on replay; expired or unknown history fails closed with 503. A recurring `upstream_affinity_purge` job removes expired mappings in bounded indexed batches outside the proxy path, every 10 minutes with up to 30 seconds of jitter by default.

### Fixed

- Subscription routing no longer demotes usable `KnownBase` or `PartialBase` quota solely because the provider reports `allowed_warning` or a surpassed threshold. Warning signals remain observable, hard-negative quota states still block routing, and the lower-priority Overage tier retains its warning penalty.
- Response-stream failures now retain bounded, redacted transport error chains, dedicated tracing spans, and exactly-once termination metrics through completion. Fully delivered Content-Length passthrough responses are no longer misclassified as cancelled when the client stops polling at the declared length.
- Anthropic native web-search history now keeps exact upstream affinity across cache misses and quota-driven routing changes. cc-lb persists only SHA-256 digests of opaque `encrypted_content`, fails closed when affinity is unknown, conflicting, unavailable, or cannot be persisted, and gates streaming search-result events until the mapping is durable.
- Upstream-affinity persistence now uses atomic bounded batches, with fixed-shape PostgreSQL array inserts and bounded SQLite statement caching. SSE observers share parsed events, affinity matching avoids quadratic key scans, and JSON traversal skips redundant work while preserving routing, replay, and fail-closed delivery semantics. Storage latency and batch-size metrics expose the remaining persistence cost.

## [0.4.6] - 2026-09-08

### Added

- Anthropic OAuth credentials now persist refresh-token expiry reported by the token endpoint, expose it through the admin status API, and show the remaining lifetime on upstream detail cards while keeping existing credentials compatible.

### Fixed

- Admin charts and request lists retain successful data during background refreshes instead of replacing it with skeletons. Rolling quota queries now keep stable cache keys and update their time bounds when responses arrive; range changes preserve the displayed chart until replacement data is ready.
- Histogram and detail queries no longer reuse another filter or entity's data. Query cancellation also preserves the existing 30-second request timeout.
- Admin editing sessions now retain their starting revision, isolate principal drafts, and preserve unsaved changes through external updates. Shared locale, timezone, and theme preferences update all mounted consumers.
- Live-event reconnection uses the current filters, keeps connections through short tab switches, and excludes intentional pauses from failure tracking. Query subscriptions and memoized request rows avoid unchanged-data rendering work.
- Command palette actions survive lazy route loading, plugin upload callbacks survive modal transitions, and Audit exposes only supported principal/time filters. Unsupported in-app admin-token rotation is replaced with accurate restart guidance.
- Request-detail timelines retain live data while final details load, session-detail errors retain mobile back navigation, and previously omitted state-management tests are collected.
- Soft-deleted upstream and principal names can be reused with new resource IDs while active-name uniqueness and historical records remain intact.
- PostgreSQL principal-cost aggregation now reads materialized cost columns from a covering index instead of decoding request payloads, while a compatibility trigger protects rolling deployments.
- PostgreSQL read-path migrations now allow 90 seconds for backfills and index builds, and can be replayed after a rollback rewinds their migration registry entries.
- Principal usage totals now use static filtered and unfiltered cost queries backed by covering indexes, skip dense empty buckets, and coalesce identical reads behind a two-second cache.
- Subscription quota series and provider-lot calculations now bound work to the requested range while preserving left-anchor state, and quota analysis filters usage rollups in storage with a stable 120-second query key.
- Subscription quota analysis now rejects caller-supplied ranges above 20,000 one-minute buckets before storage reads, while all supported 1h/6h/24h/7d ranges remain unchanged.
- Overview requests principal totals without dense time-series buckets and caps pooled-quota chart points while preserving bucket peaks and exact latest values. Pool-history defaults remain unchanged.
- Rollup-backed Overview polling now revalidates with weak ETags derived from the persisted rollup checkpoint before response construction; live principal-cost reads remain uncached.
- Warmup history and cache keepalive session lists now load only when their drawers open, eliminating hidden detail-page reads.
- Prompt-cache request analysis now reuses exact token-prefix counts, incrementally tokenizes nested breakpoints on a bounded blocking executor, and exposes low-cardinality Prometheus work metrics. Cache-control hashes, token estimates, routing, observations, and upstream request bytes remain unchanged; Request Log timelines exclude post-response observability work.

## [0.4.5] - 2026-08-24

### Fixed

- Scheduler housekeeping now reaps stale job locks before deleting workers, cleans the production `cache_keepalive` queue, and correctly decodes PostgreSQL attempt counters. This prevents stale worker references from blocking cleanup.
- Cache keep-alive snapshots now use a compact, compressed ciphertext format, keep the same payload across synthetic refresh generations, and discard ciphertext when a session terminates. Legacy JSON ciphertext remains readable and is rewritten once if its session renews.
- Streaming upstream body transport failures are now recorded as upstream stream failures instead of successful requests. Compressed SSE decode failures on the upstream-response leg are recorded as `upstream_response_decode_error`; this identifies the failing proxy leg, not whether malformed bytes originated at the provider, transport, or local decoder. When response transformation is active, cc-lb also emits an identity-encoded `api_error` frame; compressed passthrough responses remain byte-identical. Unterminated identity SSE and transform-active SSE responses emit the same client error and are recorded as upstream framing failures. Transform-hook and transform-local decode failures emit `response_transform_error` instead of replaying compressed bytes without `Content-Encoding`. Existing response-transform failures and HTTP error classifications remain authoritative.

## [0.4.4] - 2026-08-18

### Fixed

- Runtime logging now enforces `RUST_LOG` or `observability.tracing_level` across the dynamic tracing layer stack, so `DEBUG` and `TRACE` events no longer bypass an `info` filter.

## [0.4.3] - 2026-08-18

### Fixed

- Overview Top principals cost enrichment now uses principal-leading range indexes instead of normalizing or aggregating every request event in the selected period. Legacy non-UUID principal identifiers retain their normalized fallback path, and zero-cost recorded components remain visible.
- PostgreSQL request-event tail polling now seeks the highest sequence below the snapshot visibility horizon with a backward primary-key scan instead of aggregating the full event table twice per second.

## [0.4.2] - 2026-08-18

### Added

- Overview KPI cards now share synchronized hover/focus details with exact timestamps and values. Tokens also chart cache-miss ratio and show its period average, while Top principals show each principal's period-average cache-hit ratio.
- Top principals now break virtual cost into Input, Output, Cache create 5m, Cache create 1h, Cache read, and any unattributed remainder. Pointer hover and keyboard focus expose exact category and total values without fabricating splits for legacy or incomplete data.
- Hermes Agent requests now preserve the stable root conversation identity and classify main, subagent, session-title, and compaction traffic across Anthropic Messages and OpenAI-compatible chat-completions requests.

### Fixed

- Live Request Logs now re-render rows received over SSE and preserve correct pagination when a new live row displaces the historical page tail.
- Admin operations that wait on the server now use single-flight submission, visible progress labels, disabled conflicting controls, and dismissal protection for pending or one-time-secret dialogs. This prevents duplicate API key issuance and other same-tick duplicate writes.

## [0.4.1] - 2026-07-31

### Added

- Request Logs now provide a request-density histogram backed by `GET /admin/v1/events/histogram`. It replaces the fixed relative time presets with drag, resize, pan, zoom, absolute range controls, and row-centered shortcuts; shares the table's filters and error classification; and keeps live tailing only while the upper bound remains open.

## [0.4.0] - 2026-07-31

### Changed

- **BREAKING**: Removed the `event_bus.transport` config key. The event fanout now follows the storage backend: postgres always runs pg_notify fanout, sqlite always uses the in-memory bus. A config that still sets `event_bus.transport` fails to load. The postgres backend now requires `cluster.instance_url` and a cluster token; the Helm chart injects both and requires `secrets.clusterToken` unless `secrets.existingSecret` supplies the token.
- New principals receive the built-in `subscription-preference` Router chain entry at order `0`, and its presence is the enabled state. Existing principals and operator-configured chains remain unchanged on upgrade. Use the plugin-chain endpoints to insert, remove, or reorder the entry.
- Upstream warm-up is now opt-out for `anthropic_oauth`: `warmup_enabled` defaults to `true` for OAuth upstreams created through the admin API and through the OAuth flow. Other upstream kinds remain disabled by default. Creating an `anthropic_oauth` upstream no longer fails when warm-up is on without credentials; the warm-up scheduler already skips credential-less upstreams.
- Request logs show the request kind in its own `Request kind` column instead of a badge crowded into the session cell, and the request drawer lists it as a separate `Request kind` row with the full kind (`subagent`) rather than the table's abbreviation.

### Fixed

- Request-log model filtering now matches a case-insensitive prefix instead of the full model ID, so `claude-sonnet` finds `claude-sonnet-4-5-20250929`. Historical SQL, the live SSE tail and the dashboard row filter share the predicate, and the Model input commits once typing settles instead of re-querying and reconnecting the stream on every keystroke.
- Subscription routing and warmup now use only quota windows reported by each upstream, so accounts without a shared `7d` window continue through `5h` and model-scoped weekly quota while preserving shared-weekly precedence when both exist.
- The `db_unreachable_503` chaos test now calls the real `/admin/v1/principals/{id}/keys` route instead of a path that no longer exists, so it exercises its assertions again.

## [0.3.1] - 2026-07-28

### Changed

- Cache-affinity prefix hashing moves to schema 5 (`cc-lb-cache-v5:*` domain tags). Warm prompt-cache state recorded by earlier versions is dropped on hydration, so the first deploy after upgrading starts cold and re-warms over subsequent requests. No data migration is required.

### Fixed

- API key rolling limits now persist in durable usage buckets shared by every replica, so a restart or a second instance no longer resets or double-counts a key's rolling window.
- Prompt-cache simulation now models top-level `cache_control` (automatic caching). Such requests previously produced no breakpoints, leaving cache-affinity routing blind and recording no warm entry.
- Prompt-cache simulation now keeps `thinking`, `redacted_thinking` and `tool_reference` blocks in the prefix chain, and salts the documented request-level invalidators (`thinking`, `output_config.effort`, `speed`, `tool_choice`) at the tier each one affects. Requests differing only by replayed reasoning or by a changed invalidator no longer predict a hit the provider misses, and `tools`-tier prefixes stay byte-stable across those changes.
- Minimum cacheable prefix lengths now follow the provider table. Opus 4.7 is 2048 rather than 4096, which was discarding cacheable prefixes in that range; Opus 5 and Mythos 5 are 512, and Mythos Preview and Haiku 3.5 are 2048.
- Model pricing fallbacks no longer overcharge current Opus models by 3x. The cold-start catalog priced Opus 4.5 at $15/$75 instead of $5/$25, and the routing family fallback applied a blanket `claude-opus` rate correct only for Opus 4 and 4.1; both are now version-aware. Mythos, which previously returned unknown pricing and disabled cache scoring for that family, is now covered.
- One-hour cache writes now derive as 2.0x base input through a single shared helper, so the billing and routing paths no longer disagree whenever a catalog 5m rate is not exactly 1.25x base.
- Admin and dashboard token totals now include cache creation and cache read tokens. They previously summed only input plus output, understating a cached workload by an order of magnitude.

## [0.3.0] - 2026-07-25

### Added

- Admin request logs now preserve the observed OMP session ID and classify request kind, including main, advisor, subagent, recap, compaction, session-title, auto-thinking, and side requests.
- Admin request logs now preserve Claude Code agent lineage, parent-session context, client app mode, and session-ID source across SQLite/PostgreSQL and display them in request detail drawers.

### Changed

- Prompt-cache routing is now always enabled; prompt-cache observations are persisted and lifecycle drift observation starts with the server. Legacy prompt-cache disable switches are ignored with warnings.

### Fixed

- Subscription routing now fails locally when every OAuth upstream has exhausted a required quota window and no API-key fallback exists, instead of dispatching to a known-exhausted upstream.
- Subscription routing now activates Sonnet and Opus scoped weekly limits only when observed, preserves stale hard-negative base quota signals until reset, and requires fresh positive evidence before using overage quota.
- Claude Code main, compaction, side-question, notification, and header-less subagent requests now receive accurate request-kind labels in admin logs.

## [0.2.1] - 2026-07-24

### Fixed

- PostgreSQL-backed request history now reads from indexed materialized list columns, avoiding multi-second log-page loads caused by per-row payload decoding and sorting.

## [0.2.0] - 2026-07-23

### Changed

- **BREAKING**: Removed the `redb` storage backend entirely. SQLite is now the default storage backend for local development and CI. The `StorageConfig::Redb` and `BackendKind::Redb` configuration options are no longer supported.
- **BREAKING**: Upstreams, principals, and plugin chains are now managed via the database instead of TOML configuration sections. All administrative operations go through the dashboard or the `/admin/v1/*` REST API. See [docs/runtime-management.md](docs/runtime-management.md) for migration and API reference.

### Added

- **SQLite storage backend**: Added a new SQLite storage backend as the default database for local development and CI.
- **Per-principal plugin overrides**: Config authors can now configure custom plugins for individual principals.
- Validation, preflight checks, and hot-reload behavior now operate on an all-or-nothing basis.
- Admin `/status` JSON response now includes a `principals` map showing active overrides with redacted configuration hashes.
- Backward compatibility is fully preserved: zero-principal-plugin configurations remain unchanged, producing a byte-identical observe stream.

[Unreleased]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.2.1...HEAD
[2.2.1]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.2.0...cc-lb-v2.2.1
[2.2.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.1.0...cc-lb-v2.2.0
[2.1.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.0.2...cc-lb-v2.1.0
[2.0.2]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.0.1...cc-lb-v2.0.2
[2.0.1]: https://github.com/isac322/cc-lb/compare/cc-lb-v2.0.0...cc-lb-v2.0.1
[2.0.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v1.0.1...cc-lb-v2.0.0
[1.0.1]: https://github.com/isac322/cc-lb/compare/cc-lb-v1.0.0...cc-lb-v1.0.1
[1.0.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v0.8.1...cc-lb-v1.0.0
[0.8.1]: https://github.com/isac322/cc-lb/compare/cc-lb-v0.8.0...cc-lb-v0.8.1
[0.8.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v0.7.0...cc-lb-v0.8.0
[0.7.0]: https://github.com/isac322/cc-lb/compare/cc-lb-v0.6.0...cc-lb-v0.7.0
