# Runtime Management

This document describes the architecture, API, and operations of the database-backed runtime management system in cc-lb.

## Overview

This system transitions cc-lb from static TOML configuration files to a dynamic, database-backed runtime management model. You no longer define upstreams, principals, or plugin chains in `cc-lb.toml`. Instead, all runtime configurations are stored in the database and managed dynamically. This change allows you to add, update, or delete resources on the fly without restarting the proxy. You can perform these operations through the web dashboard or directly via the admin v1 REST API.

Local HTTP limit admission checks whether a single request can fit within each configured cap before checking temporary exhaustion. Requests reserves one request; Input uses estimated input; Total uses the saturating sum of estimated input and requested maximum output; Cost uses the estimated cost reservation. Non-generation operations reserve zero output. For provider-specific generation requests, an effective `OutputTokens` limit requires an output bound recognized for that operation; without one, admission rejects the request before upstream dispatch with `400 invalid_request_error` and no retry hint. Requests without an `OutputTokens` limit remain unchanged, and unspecified output under existing Total or Cost estimates remains input-only for this change. A reservation that strictly exceeds a configured Requests, Input, Total, or Cost cap returns `429` with `x-should-retry: false`, no `Retry-After` header, and no `error.retry_after_seconds` body field. Equality alone does not trigger this rejection.

Temporary window exhaustion returns `429` with `x-should-retry: true`, `Retry-After: 60`, and `error.retry_after_seconds: 60`. Concurrency exhaustion returns `429` with `x-should-retry: true`, `Retry-After: 1`, and `error.retry_after_seconds: 1`. An output-cap violation remains `400 invalid_request_error` without `x-should-retry`, `Retry-After`, or a body delay. Per-request feasibility violations take precedence over temporary exhaustion.

A reduced cold allowance below a positive configured cap remains temporary and retryable if the request fits the configured cap. A configured Requests cap of zero cannot admit a request requiring one. These rules require no database migration.

With several replicas, rolling limits are shared about once per second, so a burst across replicas can briefly exceed a cap. See the [consistency contract](./consistency-contract.md).

When every subscription that could serve a request has used up its quota and no API key can take over, cc-lb answers `429` instead of sending the request. The log records it as `route_no_upstream_after_filter`. The error is the one the provider's own clients stop on:

- OpenAI: `usage_limit_reached` with `resets_at` (Unix seconds) and `resets_in_seconds`. On a Responses WebSocket the same error arrives as an `error` event with `status: 429`.
- Gemini: `RESOURCE_EXHAUSTED` with a `QUOTA_EXHAUSTED` `ErrorInfo` and a `RetryInfo` delay in `details`.
- Anthropic, xAI, and Muse: `rate_limit_error`.

`Retry-After`, `error.retry_after_seconds`, and `(reset after 16h 48m)` in the message give the earliest known time at which one of the subscriptions has quota again. They are left out when no reset time is known, or when a reset has just passed and cc-lb waits for the next usage reading. A subscription whose reset time is unknown can recover earlier. HTTP responses carry `x-should-retry: false`, unlike a temporary key limit, because SDKs wait for the whole `Retry-After` before they retry.

cc-lb decides this before router plugins run, over every subscription that could serve the request, including those cooling down after an error. It applies only when the router chain contains the built-in subscription preference filter. If the only such subscription is an exhausted Anthropic, OpenAI, or Gemini one, it still receives the request, and the provider's own answer reaches the client. As soon as one subscription has quota left, even if it is cooling down or a router plugin refuses it, requests are routed as usual, and a pool that ends up empty gets `503`. Inactive subscriptions and requests that no subscription accepts do not lead to this `429` either.

## Architecture

The runtime architecture relies on a lock-free `DynamicView` snapshot managed via an `ArcSwap` primitive. When configuration changes occur in the database, the server builds a new immutable `DynamicView` snapshot and swaps it atomically. This design ensures that active request-handling threads never block on configuration updates.

In multi-replica deployments, replicas synchronize their local views using Postgres `LISTEN/NOTIFY` channels for sub-second updates. If a notification is missed, a background reconciler polls the database every 60 seconds as a fallback. The system uses a single rebind primitive to safely commit staged plugin slots and rebuild the routing table.


## Admin v1 REST API

Administrative operations use the providers configured in `admin.auth.providers`. A static-token provider accepts its environment-backed Bearer token in the `Authorization` header.

The default admin listener is `[::1]:9090`; use `http://[::1]:9090` for the examples below. Proxy traffic uses a separate listener on port 8080 (`http://localhost:8080/v1/messages`).

### Admin access control (RBAC)

Admin RBAC governs the admin API, not proxy principals or proxy keys. Authentication remains required in all three modes:

| Mode | Ordinary admin routes |
|---|---|
| `off` (initial mode) | Allow eligible authenticated actors without checking their route grants. |
| `shadow` | Allow the same requests and record `shadow_would_deny` on a best-effort basis when a grant is missing. |
| `enforce` | Require the route's permission. Missing grants return `403`. |

RBAC management routes check permissions in every mode. Disabled actors and identity kind mismatches are denied even in off and shadow. `GET /admin/v1/auth/session` reports the current identity, grants, and mode without requiring a route grant. `GET /admin/v1/connect`, which feeds the Connect page, also needs none.

#### Assign roles and enable enforcement

1. Have the first administrator sign in through the intended provider. cc-lb enrolls verified identities by issuer and subject, not email. Use a verified static bearer on a trusted bearer-only path to bind the built-in **Admin** role to that actor. First sign-in does not promote anyone.
2. In Access, assign a built-in role to each operator who needs one, then add custom roles for narrower duties. An actor can hold one built-in role plus custom roles; grants from all active bindings are combined. Replacing a built-in leaves custom bindings in place. Check all bindings when revoking a permission.
3. Leave the default unset or select any live built-in or custom role. It applies only when a new human is first enrolled. Changing the default does not backfill existing actors or change their assignments. In the admin UI, selecting a role that includes write, export, higher-risk (`★`), or RBAC management permissions prompts for confirmation with a breakdown of those permissions.
4. Move from `off` to `shadow`, exercise normal operator workflows, and review `shadow_would_deny` in the audit log. Correct missing grants or remove unneeded access, then move to `enforce`. Before enforcing, drain older admin replicas that do not enforce the policy.

**Viewer** can read dashboards and upstream usage, normalized quotas, status, redacted upstream and warmup metadata, principal metadata and allowed models, plugin registry metadata and references, and the recent-event list and histogram. The event list includes session linkage and upstream error summaries but not request or response bodies. Viewer has no write grants and cannot read event detail, delta or streams, account metadata, principal keys, the config editor or audit logs.

**Admin** receives the full catalog when initialized. After an upgrade, review each pending built-in proposal and select **Apply** to adopt its additions and removals for every holder. Until Apply, even a newly assigned Admin receives only the adopted list and may get `403` on a new action. Applying a proposal to a role that is currently set as the default updates grants for both existing holders and future enrollments immediately.

A standing manager is an enabled human admitted by the shared profile who has `admin_roles:write`, `admin_role_bindings:write`, and `admin_roles:escalate`. In a human-enabled profile, keep at least one standing manager after bootstrap; enforce requires one. A standing manager or verified break-glass can advance one mode at a time.

#### Break-glass, admission changes, and rollback

A verified static bearer such as `CC_LB_ADMIN_TOKEN` has every permission known to the binary. This break-glass identity has no actor row or assignments and never counts as a standing manager. Use it to bootstrap or restore a manager binding and, if necessary, lower the mode. Only break-glass can downgrade. Downgrading reopens ordinary routes to eligible authenticated actors across the admin fleet; drain ordinary ingress first. A deliberately adopted static-only profile can enforce without a human manager.

All admin replicas serving the same policy database must load the same admission profile. Its fingerprint covers provider configuration, including a static token's environment variable name, but excludes the token value. A mismatch blocks admin readiness and authorization. Change the deployment config, then inspect it with `cc-lb admin-profile show --config PATH`. With ordinary ingress and admin replicas and streams drained, use `cc-lb admin-profile replace --config PATH --expected-fingerprint HEX --expected-settings-etag N` with the stored values and the required credential preflight. See [ADR 0018 §5](./adr/0018-admin-rbac-authorization.md#5-break-glass-and-the-admission-profile) for preflight, isolated handoff, and bearer rotation. Rotating the value of the same environment variable requires restarting replicas, not replacing the profile.

Lowering the mode retains role assignments. There is no automatic rollback of an applied built-in: adopt a corrected release proposal or restore a custom role through a fresh edit. An older RBAC binary cannot write at a newer catalog epoch, and a pre-RBAC binary ignores the policy. Keep incompatible binaries off admin ingress and use a compatible writer for recovery. See the [consistency contract](./consistency-contract.md#admin-rbac-policy) for when policy changes take effect.

### Current-mode client acceptance

The proxy route tables below describe shipped operations and upstream credential eligibility. The agy 1.5.9 Gemini API-key mode has feature-specific client evidence through a clean-master cc-lb build for multi-turn coding tools, thought-signature continuity, conversation resume and native-part preservation. The A01 file-inspection result uses the corrected criterion applied to every run: any actual client file inspection counts, including `run_command(cat)`. The agy Code Assist/OAuth mode remains unverified because no healthy entitled subscription account was available. These observations do not establish full agy subscription compatibility.

In the agy API-key mode, the client calls Gemini `generateContent` and `streamGenerateContent`. `countTokens`, model discovery, and related `v1internal` Code Assist methods are outside that client's reachable API-key path. Gemini API-key `cachedContent` remains bound to its creating upstream; if that owner is unavailable, cc-lb returns `409 upstream_affinity_unavailable` and does not fail over.

The [client capability ledger](https://github.com/isac322/cc-lb/blob/master/docs/client-capabilities.json) records acceptance boundaries and evidence. The A14 clean-master run used source commit `9767566cf9f0be0e971a91657e99504f3c2556bc`, cc-lb binary SHA-256 `b7b35c678d15e6f0dca93c0fa90ecb48685999c3a96ab8b08d42877115b137c9`, and the agy 1.5.9 binary SHA-256 `fad3628ad91fe8613a72f074a1c5fde7cd816517788a5b9be96703f7d256741a`. Twelve observer request byte sizes matched cc-lb `request_body_bytes`, and all twelve requests retained `functionDeclarations=14`. The raw upstream request body was not captured. Source and descriptor coverage does not establish execution; acceptance requires the exact client, upstream class, required entitlement, and real feature execution.
The retained sanitized A14 execution record is [`a14-clean-master-record.json`](https://github.com/isac322/cc-lb/blob/master/tests/real-client/provider-e2e/agy159/a14-clean-master-record.json). It records the observed client-visible results and owner-affinity checks; the raw upstream request body was not captured.
| Endpoint family | Current-mode boundary |
|---|---|
| Vendor OAuth issuer flows | Authorization, device authorization, token exchange, refresh, and revocation retain the vendor issuer contract; a proxy principal key does not replace vendor identity. |
| Telemetry, Statsig, and feedback | Configured analytics-events can follow `chatgpt_base_url`; genuinely direct Statsig and feedback requests require separate vendor-service evidence. Configured client OpenTelemetry export is a separate destination and contract. |
| Updates, install, and pets | Distribution and asset retrieval are separate from generation-route acceptance. |
| GitHub archives | Archive retrieval retains the GitHub download and authorization contract. |
| Signed bytes | Fetch the signed destination under its own authorization contract; proxy or upstream credentials must not be forwarded automatically. |
| Cloud internal ThreadService and preview models | Codex internal HTTP/2 ThreadService and `/v2/models` preview access require their own service contracts and entitlements; REST Cloud tasks and generation results do not establish either. |
| Identity and JWKS | Default-off identity paths require explicit enablement and separate validation. |
| Configured remote environment, Noise, messageboard, and MCP | Require the configured remote service and real session execution; local or recorded traffic does not establish remote acceptance. |
| Authenticated plugins and remote-control | Not supported. Codex plugins are enabled by default, but authenticated plugin and remote-control traffic belongs to one ChatGPT account and is not proxied. |
| Workspace-switch-token | Not supported. Account switching belongs to one ChatGPT account and is separate from vendor issuer OAuth flows. |

cc-lb does not proxy account-bound subscription surfaces: Codex account and workspace management, Apps and hosted MCP, `/backend-api` files, Cloud tasks, remote control, and agy remote-agent, remote-control, and subscription voice services. Each of these belongs to one vendor account, while cc-lb pools upstream accounts, so they are outside its routing model.

Raw Code Assist traffic, remote sessions, and voice each require separate acceptance evidence. The existing Code Assist envelope used for supported Gemini OAuth generation, background admin operations, and quota polling do not establish an inbound raw Code Assist client contract. Shipped API-key Realtime and Live tunnels retain their contracts; they do not establish subscription voice acceptance. Local microphone access is a client/device boundary; an audio HTTP request or WebSocket upgrade does not establish a working microphone or voice session. Missing usage or quota evidence remains unknown, never an invented success or zero.

These boundaries preserve the supported operations and credential classes below. The [Antigravity terms warning](https://cc-lb.bhyoo.com/docs/reference/admin-api/#oauth-flow) still applies.

### Proxy capability boundary

Provider-prefixed routes select the provider explicitly: `/anthropic/v1/...`, `/openai/v1/...`, `/openai/backend-api/codex/...`, and `/gemini/v1beta/...` or `/gemini/v1/...` (Gemini model catalogs, model actions such as `generateContent`, and interactions work under both API versions; other Gemini operations are `v1beta` only). The tables below list supported operations and eligible credentials. Shared unprefixed routes are kept for backward compatibility and retain their existing operation set only: `POST /v1/messages` and `POST /v1/messages/count_tokens` (Anthropic Messages), `POST /v1/responses` (OpenAI Responses, plus the `GET /v1/responses` WebSocket upgrade), and Gemini `POST /v1beta/models/{model}:generateContent` / `:streamGenerateContent` / `:countTokens` (also under `/v1/models/{model}`). Every other unprefixed operation returns `404 operation_not_supported`; new operations require a matching provider prefix.

Provider-owned state referenced inside a supported HTTP generation request is forwarded unchanged and kept on its owning upstream through upstream affinity. cc-lb records a SHA-256 digest of each state id together with the upstream that created it, and routes later requests that reference the id only to that upstream:

- Anthropic Messages: web-search `encrypted_content`, file ids in `file` / `container_upload` blocks, and container ids.
- OpenAI HTTP Responses also records typed `reasoning`, `compaction`, and `compaction_summary` items when they carry `encrypted_content`; nested tool-schema annotations are request data, not provider-owned state. When a request contains unknown `reasoning.encrypted_content` (and no `previous_response_id` or `conversation`, and no `compaction`/`compaction_summary` encrypted items), `[upstream_affinity] unknown_openai_reasoning` defaults to `hybrid`: multiple eligible OpenAI upstreams strip unknown `reasoning` items upfront, while a single eligible upstream (or a resolved owner with additional unmatched `reasoning` items) tries verbatim first and retries once on the same upstream with only unowned `reasoning` items stripped on `400 invalid_encrypted_content` before any response frame is emitted; `compaction`/`compaction_summary` remain fail-closed (`409`), and `fail_closed` restores `409` for unknown reasoning items. Similarly, when a request's only OpenAI affinity state is `reasoning.encrypted_content` whose recorded owner upstream is disabled, quota-exhausted (`subscription_hard_blocked`), or fails pre-processing (`429`, `401` after refresh, signer/sign failure, or open circuit breaker) before any response starts—with `previous_response_id`, `conversation`, `prompt`, `compaction`, `compaction_summary`, and account-owned file/container/vector-store/item references absent—`[upstream_affinity] unavailable_openai_reasoning_owner` defaults to `strip_and_failover`, stripping `reasoning` items and failing over onto another healthy non-exhausted eligible OpenAI upstream when one exists (never downgrading API-key-only public `/v1/responses` requests onto OAuth, never masking `429` as `409` when all replacements are exhausted, and failing closed with `409` when the owner itself is disabled and no replacement remains); `fail_closed` rejects unroutable owners with `409 upstream_affinity_unavailable` and relays upstream `429` without failover. On Codex backend WebSocket chained `previous_response_id` turns (`store != true`, with `conversation`, `compaction`, and account-owned references absent), when the owner is quota-exhausted or hits a pre-`response.created` `429`/availability failure and a healthy replacement OAuth upstream exists, `strip_and_failover` evicts the owner's in-session response affinity and returns `400 previous_response_not_found` so Codex replays full history onto the replacement upstream; public `/v1/responses` never synthesizes `previous_response_not_found` on `429`. Affinity storage or persistence failures remain `503`.
- The stripping and `compaction` rejection described above apply when the owner or the replacement is not an `openai_oauth` upstream. Between ChatGPT-subscription (`openai_oauth`) upstreams, encrypted conversation state is portable. In a December 2026 test, two ChatGPT Pro accounts accepted each other's `reasoning`, `compaction`, and `compaction_summary` items, and one account answered from a transcript the other had compacted. When the owner and the replacement are both `openai_oauth`, cc-lb therefore forwards these items unchanged instead of stripping them, `compaction` and `compaction_summary` no longer block the failover, mixed OAuth history goes to the latest healthy owner with every item kept, and `hybrid` sends unknown reasoning unchanged when every candidate is `openai_oauth`. If the replacement rejects the state with `400 invalid_encrypted_content`, cc-lb retries once with removable reasoning items stripped and otherwise relays the provider error. API-key destinations, explicit `store: true`, `previous_response_id`, `conversation`, account-owned references, and `fail_closed` keep the rules above. Accounts in different ChatGPT organizations were not tested.
- Gemini generateContent, countTokens, embeddings, cache creation, and Live setup: `cachedContent` references (including nested `generateContentRequest.cachedContent`), Developer API files (`fileData.fileUri` naming `files/<id>`), and custom voices. Both camelCase and snake_case fields are read, as is `extra_body.google.cached_content` on the OpenAI-compatible chat completions route. A known owner pins the request; resources with different owners return `409`. An unknown cache also returns `409`, while files and voices cc-lb does not know follow normal routing. `thoughtSignature` is forwarded but is not treated as affinity state.

- Gemini Live: `sessionResumption` handles. When the setup asks for session resumption, cc-lb binds each handle to the upstream and Vertex location that issued it before delivering the handle. A resumed session goes only there. If that upstream is unavailable or its identity changed, the session ends with `409 upstream_affinity_unavailable`. If the binding cannot be stored or read, the session ends with a `503` error. A handle that cc-lb has no binding for follows normal routing. Bindings expire after 25 hours.
- Gemini cachedContents creation: the exact `POST /gemini/v1beta/cachedContents` operation is available only with Gemini API-key and regional `vertex_credential` upstreams and explicit-caching Gemini 2.5 and Gemini 3 family models. Speech, transcription, translation, and Live models are excluded. Gemini 4+ explicit caching, other models, and non-create `cachedContents` API surfaces remain HTTP `404 operation_not_supported`. cc-lb forwards the request body unchanged and binds a successful canonical response `name` in the form `cachedContents/<id>` to the selected upstream before returning success; later `generateContent` and `countTokens` requests that reference that name remain pinned to its owner.

  Provider `4xx` and `5xx` responses retain their original status and create no owner binding. An unbound reference returns HTTP `409` with `api_error`; an unavailable owner returns HTTP `409 upstream_affinity_unavailable`, without cross-credential failover. Each cached-content binding is checked against its owner upstream's identity epoch. Replacing the API key or changing the base URL or project invalidates it; re-saving the same URL or project and refreshing access metadata preserve it. API-key replacement conservatively invalidates bindings even when the same key is entered again. Later reuse of an invalidated binding fails closed with HTTP `409` until a new resource is created, and a stale create response cannot rebind after an owner identity change. Affinity storage read/persistence failures (as well as malformed, non-JSON, or noncanonical create responses, and missing, invalid, or expired `expireTime`) return HTTP `503` without a success body.
- Gemini interactions: cc-lb binds the ID of a stored interaction to the upstream that created it before the client sees the ID, in JSON answers and in streams. Later requests that name the ID, in `previous_interaction_id` or in the path, go only to that upstream and never fail over; its own errors, such as `429`, are relayed. An ID that another principal created, or that cc-lb does not know, is never sent to a provider, even with one upstream: a new interaction returns `400 invalid_request`, as Google does, and an operation on the ID returns `404`. A new interaction also returns `400` for an unknown `cached_content` and when it names resources of different upstreams, and `409` while the owning upstream is unavailable. Apart from that, `cached_content`, Developer API files (`uri`) and custom voices follow the rules for `generateContent`. Bindings last at least 55 days, as long as Google keeps the interactions of a paid project. Replacing the API key or changing the base URL invalidates them, and deleting an interaction leaves the binding, so Google answers later reads with `404`.
- Muse: response, file, container, video and 3D job IDs in supported request fields, including token-count requests. See the [Muse endpoint reference](#muse-endpoint-reference).
- Prompt-cache analysis and cache-aware routing apply to Anthropic breakpoints, scoped older-model OpenAI Responses observations and Gemini implicit caching. Native pricing is exposed when catalog data exists. GPT-5.6+ accounting keys remain neutral.
- Gemini generation, including Helium, can prefer an upstream that handled a matching prefix without a session ID. Matching accounts for thinking configuration, output format, ordered tools, system instructions, conversation history and response schemas. cc-lb hashes parsed objects in canonical key order. Google may distinguish wire order. Keep tool order and model signatures intact. See [Google’s prefix rules](https://ai.google.dev/gemini-api/docs/generate-content/caching#prompt-prefix-ordering).
- The built-in `subscription-preference` router compares expected Gemini savings across eligible upstreams, including on retry. Removing the entry disables this preference, even with an empty or custom-only chain. Cache estimates remain available to custom filters. Explicit ownership and session continuity still apply. For API keys, the built-in ranks only candidates that passed all filters. Put restrictions before the built-in for OAuth pools because it can select a single subscription. A longer recent input can outweigh an older confirmed read. For each destination, cc-lb uses the largest expected read among matching input boundaries. It never adds overlapping prefixes. Equal estimates follow the configured terminal strategy. A shared template alone can only break a random tie.
- Confirmed Gemini reads fade with age. Each process combines several possible half-lives per model and destination, updating their weights when a later completed request reports a discount. After a prior confirmed hit and at least a minute of idle time, a complete native response with matching prompt, candidate, thinking and total counts but no cache counters lowers the estimated chance of a reported discount. This does not change billing or record a zero read. Partial or inconsistent usage stays unknown. Repeated unconfirmed observations of the same input cannot renew an active one-minute preference. After the first minute, older matches increasingly yield to ordinary routing. The bounded index can evict a hint at any time and discards it by [Google’s 24-hour upper bound](https://docs.cloud.google.com/gemini/platform/models/capabilities/context-caching). A hint never guarantees that Google still holds the prefix.
- Completed inputs meeting the model minimum can seed a new cache even when the read count is absent or zero. These estimates fade over one minute. A zero replaces the old hit across the same scope. Each process learns the fraction reused separately for prior hits, unreported reads and misses. Only a valid count from the selected, normally completed request updates that estimate.
- Scope includes principal and model. Eligible Vertex credentials on the default endpoint share evidence when project, location and owner epoch match. Other destinations stay upstream-specific. Replicas share hints and keep calibration local.
- Gemini 3.8 Flash, 3.5 Flash Lite and 4 Argon use a 4,096-token placement threshold. Gemini 4 and 3.8 Flash use a 2,050-token suffix estimate for routing. Flash Lite uses the matching input size as its ceiling. At equal rates, maximizing expected reads maximizes savings. The terminal choice does not compare region-specific markups. The 3.8 Flash estimate is empirical. Added text uses four bytes per token. Media data and thought signatures affect identity but their encoded length does not count as text. Changing default media resolution affects matching from the first media part that inherits it. Billing uses provider usage.
- Implicit cache lookup never waits for storage. PostgreSQL replicas share transient hints through `LISTEN`/`NOTIFY` on the same database. All database users can see notifications containing opaque digests, upstream ID, counts and time. SQLite keeps hints local. Restart, disconnection, eviction or queue saturation can lose hints until new requests complete. Explicit `cachedContent` stays pinned through the durable owner and expiry check.

Admin preflight is separate from client proxy routing: `GET /v1/models` and `POST /v1/messages/count_tokens` (Anthropic and Muse), `GET /v1/models` (OpenAI), and `GET /v1beta/models` (Gemini) run as direct upstream probes during key verification.

#### Model and credential selection

For public API requests, cc-lb excludes upstreams with explicit model, feature, or permission restrictions before applying the existing routing policy. It compares catalog evidence within the subscription and API pools separately. Listing a model on the API does not displace a subscription whose catalog omits an alias. Missing or expired catalogs preserve the usual routing order. A rejected state owner cannot be replaced by an unrelated account.

Model discovery runs alongside regular usage polling. It uses the configured upstream credentials to read provider model metadata and, for native xAI API keys, key access rules. Some providers expose only model names. A successful listing does not establish permission to run inference. A short-lived model rejection applies only to the credential, operation, and model that received it.

On public OpenAI image generation and edit routes, a ChatGPT subscription can serve an explicit selection of the image model used by the pinned Codex client. For other explicit image models, including GPT Image 2.5 and 2.6, configure an OpenAI API key or WIF upstream. These requests can incur API charges. If no eligible upstream remains, cc-lb returns an error. Native Codex requests and built-in tools keep their existing behavior.

#### Anthropic endpoint reference

| Method | Client path | Credentials |
|---|---|---|
| POST | `/anthropic/v1/messages`, `/anthropic/v1/messages/count_tokens` | API key, OAuth |
| GET | `/anthropic/v1/models`, `/anthropic/v1/models/{id}` | API key, OAuth |
| POST | `/anthropic/v1/complete` (legacy text completions, including SSE) | API key |

Not yet supported: files, message batches, skills, agents, and sessions.

#### OpenAI endpoint reference

ChatGPT-subscription (`openai_oauth`) upstreams serve the public OpenAI Responses surface as well as the backend-shaped Codex surface. Codex-shaped requests pass through unchanged except when `[upstream_affinity]` recovery (`unknown_openai_reasoning` or `unavailable_openai_reasoning_owner`) strips unowned or unavailable-owner `reasoning.encrypted_content` items (both can be set to `"fail_closed"` to require strict passthrough). Public requests are translated or emulated only for `openai_oauth`; they are never translated across providers. The public `/v1/responses` route (including its WebSocket form) is supported, while unprefixed `/v1/chat/completions`, `/v1/models`, and `/v1/responses/input_tokens` remain unsupported.

The native Codex alias is `/openai/backend-api/codex/*`. Its supported Responses, models, alpha search, images (`generations` and `edits`), and realtime-call create routes are OAuth-only and forward raw request and response bytes (aside from ingress auth/proxy header scrubbing and optional `reasoning.encrypted_content` recovery stripping when enabled). Realtime hangup (`POST /openai/backend-api/codex/realtime/calls/{call_id}/hangup`) and realtime WebSocket (`GET /openai/backend-api/codex/realtime`, `/openai/backend-api/codex/live`, `/openai/backend-api/codex/live/{call_id}`, and `/openai/backend-api/codex`, including V1/V2/V3 sideband join) are also OAuth-only, use `openai_public_api.realtime_origin`, and stay pinned to the owning OAuth account without crossing to API-key upstreams. Downstream credential headers, including `x-openai-actor-authorization`, are stripped before upstream signing. Codex compaction uses the native `responses` operation; the alias does not expose a separate compact route. Zstd request bodies are decoded before forwarding. Restricted principals receive a filtered native catalog; unrestricted principals receive exact upstream bytes. The alias does not expose compact, memories, wham, usage, or file routes; unknown `/openai/backend-api/*` paths authenticate first, then return the OpenAI-shaped 404 without contacting an upstream.

HTTP compatibility includes `stream:false` aggregation, model-list/model retrieval conversion, Responses compaction emulation, image generation/edit conversion, and input-token counting through a WebSocket `generate:false` turn. Public `chat/completions` is translated to Responses, including tools, response formats, token limits, streaming, `n` fan-out on one subscription account, and `stop` cutting. Realtime calls are converted to the Codex call shape; hangup, sideband, and realtime WebSocket traffic uses `openai_public_api.realtime_origin` and stays pinned to the account that created the call or session. `audio/transcriptions` is disabled by default; when enabled it uses the subscription dictation endpoint, returns text/JSON only, and the upstream retains submitted audio for 30 days.

Operations without a subscription equivalent route to an eligible `openai_api_key` upstream: stored continuations and response operations, stored chat operations, `prompt`, hosted tools, background requests, account-owned resource families, and API-key-only families such as embeddings, moderation, speech, translations, and variations. Backend-shaped requests stay on their owning account and never fail over across ownership except under `[upstream_affinity] unavailable_openai_reasoning_owner = "strip_and_failover"` (default), which can strip `reasoning.encrypted_content` for a disabled, quota-exhausted, or pre-processing-failed (`429`/`401`/circuit/signer) owner when no `previous_response_id`, `conversation`, `compaction`, `compaction_summary`, or account-owned reference is present (or evict a Codex backend WebSocket `previous_response_id` owner on exhaustion/pre-`response.created` `429` with `400 previous_response_not_found` so Codex replays full history onto a healthy replacement).

The compatibility policy handles unsupported fields by coercing, dropping, emulating, or rejecting them. Defaults include `store:true` → `false`, dropping sampling/logprob fields and unsupported metadata fields (with metadata echoed), coercing `service_tier` `auto`/`flex` to `default`, converting `web_search_preview` to `web_search`, truncation retry, and dropping `prompt_cache_retention: in_memory`. `file_search` and `code_interpreter` route to API-key upstreams when available. `response.metadata` events are removed only from translated/public-only streams, and `{detail}` errors are converted to public error objects. cc-lb stores no request or response data; only bounded request-scoped buffers are used, with a WebSocket owner body retained until that connection closes.

WebSocket `stream_id` lanes are emulated with one upstream socket per lane, typically pinned to one subscription account. The lane id is restored on client events and is never sent upstream. Lanes are bounded by admission and close on completion or disconnect; once a response lifecycle frame is emitted, an active response never moves accounts. Before any response starts, bounded pre-response recovery applies when a healthy eligible replacement exists: unchained turns can retry after pre-dispatch preparation/handshake failures or an open-socket provider `429` (API-key-owned reasoning recovery and open-socket live `429` retries after an API-key upstream admitted an unchained `store: true` turn restrict replacements to API-key upstreams, whereas initial pre-dispatch candidate failover on public `/v1/responses` for an ordinary unpinned `store: true` turn without API-key-only features can still fall through to an OAuth candidate under `store` compatibility normalization; open-socket live `429` and reasoning-owner/Codex pre-response recovery guards reject failover when non-reasoning account-owned references such as `file_id` or `vector_store_ids` are present, whereas an unpinned initial turn carrying only an unbound `file_id` without durable affinity keys can still advance across eligible API-key candidates on pre-dispatch handshake failure), under `[upstream_affinity] unavailable_openai_reasoning_owner = "strip_and_failover"` (default) `reasoning.encrypted_content`-only turns can strip unavailable owner items and re-dispatch when slot capacity permits, and Codex backend `previous_response_id` turns (`store != true`, with `conversation`, `compaction`, and account-owned references absent) can evict an unavailable owner with `400 previous_response_not_found` so Codex replays full history; continuations stay pinned under `"fail_closed"`, once a response begins, or on public `/v1/responses`. Continuation works on the latest response in the same lane; older, cross-lane, or reconnect continuations are rejected with `previous_response_not_found`.

The converted model catalog request adds cc-lb's built-in `client_version` only for public clients; a client-supplied value is preserved for Codex-shaped requests. Restricted native catalogs are filtered by the principal's allowed models; unrestricted native catalogs remain byte-identical. `memories/trace_summarize` is not mapped.

Not supported: realtime client secrets and provider operations with no safe translation. The [configuration reference](../site/src/content/docs/reference/configuration.md) describes policy settings.

#### OpenAI endpoint reference (API-key and OAuth)

| Method | Client path | Credentials |
|---|---|---|
| POST / GET WebSocket | `/openai/backend-api/codex/responses` | OAuth only (native passthrough) |
| POST | `/openai/backend-api/codex/alpha/search`, `/openai/backend-api/codex/images/generations`, `/openai/backend-api/codex/images/edits`, `/openai/backend-api/codex/realtime/calls` | OAuth only (native passthrough) |
| POST / GET WebSocket | `/openai/backend-api/codex/realtime/calls/{call_id}/hangup`, `/openai/backend-api/codex/realtime`, `/openai/backend-api/codex/live`, `/openai/backend-api/codex/live/{call_id}`, `/openai/backend-api/codex` | OAuth only (pinned call / public API origin) |
| GET | `/openai/backend-api/codex/models` | OAuth only (native catalog; allowlists filter entries) |
| POST / GET WebSocket | `/openai/v1/responses` | API key, OAuth |
| POST | `/openai/v1/responses/input_tokens`, `/openai/v1/responses/compact` | API key, OAuth (emulated) |
| POST | `/openai/v1/chat/completions` | API key, OAuth (translated) |
| POST | `/openai/v1/completions` | API key |
| POST | `/openai/v1/alpha/search` | OAuth |
| GET | `/openai/v1/models`, `/openai/v1/models/{id}` | API key, OAuth |
| POST | `/openai/v1/images/generations`, `/openai/v1/images/edits` | API key, OAuth |
| POST | `/openai/v1/audio/transcriptions` | API key; OAuth when enabled |
| POST / GET WebSocket | `/openai/v1/realtime/calls`; hangup, sideband, `/openai/v1/realtime`, `/openai/v1/live`, `/openai/v1/live/{call_id}` | API key, OAuth (OAuth calls converted; public API origin) |
| POST | `/openai/v1/embeddings`, `/openai/v1/moderations`, `/openai/v1/audio/speech`, `/openai/v1/audio/translations`, `/openai/v1/images/variations` | API key |
| Any | `/openai/v1/responses/{id}`, `/openai/v1/responses/{id}/cancel`, `/openai/v1/responses/{id}/input_items` | API key (recorded owner, else single owner) |
| Any | `/openai/v1/files`, `/uploads`, `/batches`, `/vector_stores`, `/conversations`, `/containers`, `/evals`, `/fine_tuning`, `/assistants`, `/threads`, `/skills`, `/chatkit`, `/videos`, `/audio/voices`, stored `/chat/completions` | API key (single owner) |

OAuth operations drop the canonical `/v1/` prefix and append the remaining path to the configured Codex base URL. The realtime operations use the separate public API origin. The `x-codex-turn-state` response header is forwarded unchanged.

Account-owned resources live in one API account. A response created through cc-lb keeps its recorded owner. Any other account-owned request routes only when exactly one eligible `openai_api_key` upstream exists; with none it returns `404 operation_not_supported`, and with more than one it returns `409 upstream_affinity_unavailable` instead of guessing. These requests never fail over. A realtime hangup for a call cc-lb did not create returns `404 realtime_call_not_found`.

#### Gemini endpoint reference

| Method | Client path | Credentials |
|---|---|---|
| POST | `/gemini/v1beta/models/{model}:generateContent`, `:streamGenerateContent`, `:countTokens` (also `/gemini/v1/models/{model}:...`) | API key, OAuth |
| POST | `/gemini/v1beta/cachedContents` (create only) | API key, `vertex_credential` |
| POST | `/gemini/v1beta/interactions`, `/gemini/v1beta/interactions/{id}/cancel` (also under `/gemini/v1`) | API key |
| GET, DELETE | `/gemini/v1beta/interactions/{id}` (also under `/gemini/v1`) | API key |
| POST | `/gemini/v1beta/models/{model}:embedContent`, `:batchEmbedContents`, `:predict` (also `/gemini/v1/models/{model}:...`) | API key |
| GET | `/gemini/v1beta/models`, `/gemini/v1/models` | API key, OAuth |
| GET | `/gemini/v1beta/models/{model}`, `/gemini/v1/models/{model}` | API key |
| POST | `/gemini/v1beta/openai/chat/completions`, `/gemini/v1beta/openai/embeddings`, `/gemini/v1beta/openai/images/generations` | API key |
| GET | `/gemini/v1beta/openai/models`, `/gemini/v1beta/openai/models/{id}` | API key |
| WebSocket | `/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent` | API key |
| WebSocket | `/gemini/ws/google.cloud.aiplatform.{v1,v1beta1}.LlmBidiService/BidiGenerateContent` | `vertex_credential` upstreams |

Models that Google bills per request, such as Lyria, cost the catalog's flat fee for each `generateContent`, `streamGenerateContent` or new interaction that returns audio, including each edit of an earlier song. A response without audio adds no fee. Cost limits reserve the fee before dispatch. Request events count these requests in `media_usage.audio_generations`.

Interactions run with `stream` on or off and with `store` on or off. cc-lb forwards the `Api-Revision` header as the client sent it; it was tested with revision `2026-05-20` and without the header. `background: true` and `agent` return `400` without contacting a provider, because that work outlives the request that cc-lb bills and limits. A new interaction that repeats `model`, `agent`, `background`, `store`, `stream`, `previous_interaction_id` or `cached_content` at the top level also returns `400`. `GET` with `?stream=true` is relayed, but Google refuses it for some models, such as `gemini-3.8-flash`. Listing interactions returns `404`: the list would include those that other principals created through the same upstream.

Only a new interaction records tokens and cost. Reading, cancelling and deleting one record neither, and need no token or cost budget. They hold a concurrency slot while they run, and a request limit that is already spent refuses them, but a successful one does not use up a request. `previous_interaction_id` adds stored history that cc-lb cannot see, so a cost limit reserves the opaque-input worst case, as for `previous_response_id`. Token limits check only the visible input before dispatch and then charge what Google reports. A stream that ends without `interaction.completed` is recorded as `upstream_response_incomplete`.

Google sends a whole song as one stream event, and cc-lb holds each event until all of it has arrived. If an unfinished event grows past `body.messages_cap_bytes` (32 MiB by default), cc-lb ends the stream with an error. A JSON answer may be as large as `body.max_buffered_response_bytes` (100 MiB). A song in MP3 needs about 2 MiB. A long uncompressed WAV song can exceed the stream limit: raise `body.messages_cap_bytes` or turn `stream` off.

Errors that cc-lb creates on interaction routes use the Interactions shape, `{"error": {"message": "...", "code": "invalid_request"}}`. The request log lists new interactions as `gemini_generate_content` and other operations on them as `other`.

OpenAI-compatible Gemini requests retain their `/v1beta/openai/...` path and use the Gemini API key as `Authorization: Bearer`. Native Gemini API-key requests use `x-goog-api-key`; OAuth supports generation, token counting, and the model-list routes above.

OAuth model-list requests call FetchAvailableModels with the selected upstream's stored project. The native response exposes only `name` from each model-map key and observed string `displayName` and `description` fields. The existing scoped response hook receives the raw metadata before projection; this does not add a durable catalog cache. OAuth single-model lookup is unsupported, and ListModelConfigs consumer support remains unverified. These routes do not establish a new raw Code Assist gateway or actual-client acceptance.

For native `streamGenerateContent` requests with an explicit `alt=sse` query pair and a Gemini API-key upstream, a successful upstream `application/json` response produces the existing Gemini SSE `api_error` and records `upstream_response_framing_error`. cc-lb rejects this framing mismatch without reading or parsing the upstream JSON body. OAuth envelopes, native `alt=json` or absent-`alt` JSON arrays, and non-2xx provider errors retain their existing behavior.

For the JSON/SSE mismatch described above and incomplete Gemini generation SSE events detected by the final framing check after upstream reading, cc-lb finalizes the lifecycle error type and message before delivering the terminal error frame. For these paths, request-event diagnostics survive a client dropping the response body immediately after receiving that error. This ordering guarantee does not cover earlier SSE inspection-limit failures.

On proxy request timeout, Gemini HTTP routes return HTTP `504` with a Gemini `DEADLINE_EXCEEDED` JSON error (`deadline_exceeded` on interaction routes). Other HTTP routes return plain `request timed out`.

Realtime and Live WebSockets authenticate the proxy client before upgrade and select one eligible upstream for the connection lifetime: an API-key upstream, for OpenAI Realtime also an eligible ChatGPT subscription, or for Gemini Live also a `vertex_credential` upstream. If cc-lb cannot sign with the selected upstream, it tries up to two others before it connects. An open connection never reconnects or moves to another credential. Text, binary, ping, and pong frames retain their payloads, except that Gemini Live sessions on the Developer API address served by Vertex AI rename `usageMetadata.candidatesTokenCount` and `candidatesTokensDetails` to the Developer API names `responseTokenCount` and `responseTokensDetails`. Client/provider close frames retain their explicit code and reason while propagating tunnel shutdown. A later connection failure closes the tunnel rather than returning a new HTTP response.
For OpenAI realtime transcription, connect to `/openai/v1/realtime?intent=transcription` without `model`, as OpenAI requires, and name the model in `session.update`. The request log shows the model that OpenAI confirms. cc-lb cannot check that model before it connects, so it refuses these sessions with `400` for a principal with a model allowlist, and with a limit error for a key with a cost limit. Subscription upstreams serve them only when `openai_oauth_compat.transcription` is `enabled`; the Codex alias is unaffected.

OpenAI transcription usage is recorded as OpenAI reports it, in seconds of audio or in tokens, and priced from the catalog. A realtime session adds up every transcript. In a conversation session, transcripts are priced at the transcription model's rate, separately from the conversation. A file's size does not bound its duration, so cc-lb refuses a model billed by duration, such as `gpt-transcribe`, for a key with a cost limit.

Realtime and Live WebSocket admission uses an upstream-scoped circuit breaker keyed by the stable upstream UUID, shared with HTTP requests to the same upstream. Provider `5xx` responses, transport failures, and timeouts count toward that breaker; `4xx` and other non-`5xx` handshake responses do not. Handshake errors use a generic `upstream_unavailable` error code while preserving the provider HTTP status. Before upgrade, that status and safe allowlisted `Retry-After`, `x-ratelimit-*`, `anthropic-ratelimit-*`, and `ratelimit-*` headers are returned as HTTP response status and headers; after upgrade, the status is preserved in the WebSocket error of every socket except Gemini Live, with any non-empty allowlisted headers under a top-level JSON `headers` object. An open local breaker returns a generic `502 upstream_unavailable` error. Once a provider connection owns a WebSocket, failures close it without reconnecting or failing over.

Gemini Live sends no JSON error message after the upgrade, because Google's SDKs do not treat one as a failure. cc-lb closes with a short reason and Google's documented code: `1007` for `400`, `1008` for other `4xx` and `501`, and `1011` for `429` and other `5xx`. The request log keeps status `101` and the error code. The setup message must arrive within 30 seconds, and a principal can have at most 256 connections waiting for setup; further ones get HTTP `429`.

Gemini Live clients can authenticate with a header or with the `key` query parameter that Google's JavaScript SDK uses. Other Gemini requests must send the key in a header; cc-lb does not accept `?key=` there. Conflicting keys return `401`. cc-lb removes `key`, `api_key`, `access_token`, and `auth_token` before plugins and the provider see the request.

Token and cost limits apply during a Gemini Live session. The session keeps one reservation for work the provider has not reported yet, and moves each usage report out of it as actual use. When a limit is used up while work is outstanding, cc-lb delivers the provider message that reached it and closes with `1011` and the limit's reason. With nothing outstanding, the session stays open until the next client message with content; that message is not sent and the session closes the same way. The session's request and concurrency slot count once. Limits are read when the session starts, so later edits apply to the next connection.

Enforcement during a session is an estimate, not a hard cap. Microphone audio counts before a report only when there is evidence of speech, the setup asks for all input, or the session is a live translation, which Google bills for every second. A transcription also counts the silence before speech once speech starts. A live translation with audio output also counts one output token for each input token that is not reported yet, so it can reach an output or cost limit between reports. Silence alone can therefore close a session only if it is a live translation or its setup asks for all input. Generation that has already started, several replicas, and repeated resumption can exceed a limit. If a session ends with unreported work, the limit keeps only the estimate for what was sent; request logs and metrics never show it as provider usage.

The native Vertex AI address authenticates with a cc-lb key, not a Google token, and keeps Vertex field names in responses. A full model name must match a configured project and location; otherwise the session closes with `1008`.

Gemini Live rejects the handshake with HTTP `503` and a Gemini `UNAVAILABLE` JSON error when the principal has no eligible Gemini API-key or `vertex_credential` upstream, before receiving a setup frame. This rejection records one `route_no_upstream_after_filter` request event. With an eligible upstream, model-specific routing still runs after the setup frame supplies the model.

Realtime and Live routing filters receive the parsed, bounded header session identity as `RequestContext.thread_id`, using the existing header precedence. No setup-frame metadata fallback or Claude ancestry fields are added. Principal-limit denials publish one rejected limit decision through the shared audit and metrics path before returning the existing protocol-appropriate error; rejected sessions do not contact the provider.

Successful provider upgrades publish a provider-neutral response-started milestone. Active sessions publish cumulative usage snapshots from the provider usage frames. Gemini Live reports are increments: cc-lb adds them up and prices each turn in its own context band. Google charges every turn for the whole session context, so input grows with each turn. On completion, final settlement uses the terminal cumulative usage without adding earlier snapshots again. Gemini Live snapshots retain reported thinking and tool-use prompt counts and distinguish absent, zero, positive, and invalid cache evidence. These observations do not reinterpret WebSocket frames as Anthropic SSE events or buffer the full media session.

Terminal observations retain bounded, redacted native close code/reason and available relay I/O details, along with the provider handshake request ID from `x-request-id`, `request-id`, or `x-goog-request-id`. Close frames still reach the peer unchanged. When a session ends, cc-lb sends the client any error and the close frame, then discards further client frames until the client closes, for at most one second. A client that is still streaming can therefore read why the session ended. Upgraded connections retain status `101`, including downstream cancellations; native diagnostics do not synthesize HTTP/2 fields or a new HTTP response. The connection emits one terminal completion.

With OpenTelemetry tracing enabled, Realtime and Live provider handshakes receive the current proxy child span's W3C trace context after signing, without replacing host-owned credentials or destination details.

OpenAI's `OpenAI-Beta` header is passed through. Gemini client-supplied `key=` query credentials are removed before the configured upstream key is applied. Usage accounting observes only provider usage frames: OpenAI `response.done` and Gemini frames containing `usageMetadata` or `groundingMetadata`.

New tunnel handshakes during server drain receive HTTP `503` without upgrading. Existing tunnels stop relaying and send best-effort close frames, without an explicit close code or reason, to both peers. Idle Gemini connections waiting for a setup frame also close on drain and record status `101` with `drain_rejected`. After an upgrade, drain cannot produce a new HTTP response.

Not yet supported: cachedContents operations other than create, file upload/download, batches, operations, predictLongRunning, fileSearchStores, listing interactions, background and agent interactions, agents, auth_tokens, and OpenAI-compatible files/batches. Code Assist account controls are not proxy operations: loadCodeAssist, onboardUser, retrieveUserQuota*, listExperiments, metrics, admin controls, and user settings are excluded.

#### xAI endpoint reference

| Method | Proxy path |
| --- | --- |
| POST | `/xai/v1/responses` |
| GET (WebSocket upgrade) | `/xai/v1/responses` |
| POST | `/xai/v1/responses/compact` |
| POST | `/xai/v1/chat/completions` |
| POST | `/xai/v1/images/generations` (sync only) |
| POST | `/xai/v1/images/edits` (sync only, JSON or multipart) |
| POST | `/xai/v1/videos/generations` |
| GET | `/xai/v1/videos/{id}` |
| POST | `/xai/v1/tts` |
| GET | `/xai/v1/models` |
| GET | `/xai/v1/models/{id}` |
| GET | `/xai/v1/image-generation-models` |
| GET | `/xai/v1/image-generation-models/{id}` |

These routes require proxy authentication and select only xAI upstreams. Requests pinned to the upstream that owns their state cannot fail over. Other authenticated `/xai/*` operations return an OpenAI-shaped `404 operation_not_supported` and produce one request event. Unscoped `/v1/responses` and its WebSocket upgrade remain OpenAI-only.

| Upstream kind | Credential | Default `base_url` |
| --- | --- | --- |
| `xai_api_key` | xAI API key | `https://api.x.ai/` |
| `xai_oauth` | Grok subscription sign-in or imported OAuth bundle | `https://cli-chat-proxy.grok.com/` |

Both kinds attach the stored credential with `Authorization: Bearer` and forward the corresponding `/v1/...` path without rewriting the body. OAuth defaults inference (`POST /v1/responses` with `store` unset/`false` and no `previous_response_id`, `POST /v1/chat/completions`, `POST /v1/images/generations`, `POST /v1/images/edits`, `POST /v1/videos/generations`, `GET /v1/videos/{id}`, `GET /v1/models`) to `https://cli-chat-proxy.grok.com/`. For operations that `cli-chat-proxy.grok.com` does not serve — `/v1/responses/compact`, Responses WebSocket upgrades (`GET /xai/v1/responses`), `/v1/tts`, `/v1/image-generation-models`, `store: true`, and `previous_response_id` continuation — `xai_oauth` automatically routes to `https://api.x.ai/` without requiring a manual `base_url` override (while preserving any explicit non-default custom `base_url` such as `*.api.x.ai`).

The Grok CLI proxy enforces zero data retention (ZDR): it treats `store: true` as `store: false`, so `previous_response_id`, response retrieval, and compaction do not work there. Clients can replay encrypted reasoning items with `store: false`. Because `xai_oauth` auto-routes `ApiHost` operations (`store: true`, `previous_response_id`, compaction, TTS, image-generation models, and WebSockets) to `api.x.ai`, both `xai_api_key` and default `xai_oauth` are eligible unless `xai_api_key` is explicitly pinned to `cli-chat-proxy.grok.com` (`503 route_no_upstream_after_filter`). Requests referencing account-owned external resources (`collections_search` / `collection_ids`, `attachment_search`, typed `input_file` / `file_id` references, and Files API inputs in image and video requests (`image.file_id`, `images[].file_id`, `video.file_id`, `last_frame.file_id`, `reference_images[].file_id`, `keyframes[].image.file_id`)) without a prior `previous_response_id` binding do not auto-route default `xai_oauth` onto `api.x.ai`; they evaluate `single_owner` across configured, principal-authorized, explicitly `api.x.ai`-eligible xAI upstreams before temporary credential availability or soft hints: 1 eligible owner pins with failover disabled, >1 returns `409 upstream_affinity_unavailable`, and 0 returns `503 route_no_upstream_after_filter`. Stateless built-in tools (`web_search`, `x_search`, `code_execution`, `mcp`) and `agent_count` with `store: false` keep soft session hints and normal failover. Synchronous image generation and edits (`POST /xai/v1/images/generations` and `POST /xai/v1/images/edits`, JSON or multipart) enforce image rate limits and reject `"deferred": true` pre-dispatch with `400 invalid_request_error` and one request event; `/xai/v1/images/{id}` remains `404 operation_not_supported`. `POST /xai/v1/videos/generations` records `xai_video_request` upstream affinity (`request_id`), and `GET /xai/v1/videos/{id}` polls fail-closed on the owning upstream (`UsageShape::None`, failover disabled). `POST /xai/v1/tts` (`audio` event kind) streams binary audio downstream without SSE parsing. Async media and audio operations (`POST /xai/v1/videos/generations`, `POST /xai/v1/tts`) fail closed under `cost_usd` principal limits when per-request pricing is unavailable. cc-lb does not expose response retrieval on either host. The scoped model-detail and compaction routes forward upstream, which can return `404`.

WebSocket mode routes both `xai_api_key` and default `xai_oauth` to `api.x.ai` (or configured custom `*.api.x.ai` hosts; explicit `cli-chat-proxy.grok.com` on `xai_api_key` is excluded). If the caller has no eligible upstream, cc-lb returns `503 route_no_upstream_after_filter` before upgrading.

Send `response.create` text frames on the upgraded socket. cc-lb runs any installed xAI plugin `shape` and `transform_sse_event` hooks (relaying provider frames unchanged when no hooks are installed) and sends one turn at a time on the same upstream connection. Native xAI WebSocket errors (`"code"` values `unavailable`, `resource-exhausted` / `too-many-requests`, `spending-limit` / `personal-team-blocked:spending-limit`, and `invalid-argument`) map to `503`, `429`, `403`, and `400` status/cooldown handling, and flat typeless error frames (`{"code","error"}`) are normalized onto the `"error"` event name for SSE transform hooks. Each `previous_response_id` must resolve to an upstream that owns it for the authenticated principal. In tests on 2026-12-04, `api.x.ai` rejected a same-socket `previous_response_id` continuation sent with `store: false`. It returned an untyped `{"error":{...}}` frame, which cc-lb relays unchanged. Use `store: true` to continue a response on the same socket, after reconnecting, or over HTTP.

For `xai_oauth`, cc-lb adds `x-grok-client-version: 1.0.100` only if the client omitted it. It adds no other Grok CLI identification headers. The proxy may return `426` for an outdated version; cc-lb relays it unchanged.

For HTTP Responses with `store: false`, cc-lb can replay encrypted reasoning and tool results unchanged on another Grok CLI subscription. With `subscription-preference` enabled, a full meter yields to an available subscription. When all eligible subscriptions in the team report 100%, the current account stays preferred and Grok decides whether to allow additional usage. A spending-limit `403` or `429` before streaming can trigger a retry on another eligible subscription. Each reasoning item keeps its original binding, and the last item selects the preferred account. Stored responses, conversations, compaction, account-owned resources, and WebSocket connections stay pinned. If an operator disables the original subscription, cc-lb can send the unchanged stateless history to an active Grok CLI subscription on the same team. Both accounts must be allowed for the principal. If no eligible replacement exists, the disabled owner cannot serve the request. Replay requires a matching Grok team ID from the current credentials of all owners and the destination. A team change invalidates earlier team-bound history. Bindings created before cc-lb recorded teams count as part of the original account's current team. [xAI documents](https://docs.x.ai/developers/model-capabilities/text/reasoning#when-encrypted-reasoning-is-dropped) that encrypted reasoning belongs to the team that created it and that another team's reasoning is ignored, not rejected. If team metadata is missing, only the original upstream can serve the request. A confirmed team mismatch or unverifiable mixed history returns HTTP 409.

For HTTP requests, a provider `401` counts as credential rejection, and a `403` with `code` `"spending-limit"` or `"personal-team-blocked:spending-limit"` fails over to another eligible xAI upstream when failover is enabled (requests pinned by owner affinity keep failover disabled and relay the `403` without collecting or retrying). A `400` counts only when its top-level `code` is `"invalid-argument"` and its top-level string `error` starts with `Incorrect API key provided`. Other `400` responses pass through without failover or credential state changes. Rejected OAuth credentials are excluded from routing until reconnected.

Responses WebSocket handshakes follow the same policy as OpenAI WebSockets. cc-lb treats a handshake `401` or `403` as a failed connection attempt and may try another eligible upstream. Those responses do not trigger an OAuth refresh or mark the credential as rejected. An expired token can still refresh before signing the handshake.

API-key preflight and recheck probe `/v1/models`, then send a minimal `/v1/responses` request with `store: false`. A spending-limit `403` or a `429` reporting zero requests per minute on `api.x.ai` means the key is not funded there.

Metrics and dashboard filters label this provider `xai`, and OpenTelemetry spans record scoped requests under `cc_lb.provider_scope` while preserving `http.route`. Session attribution checks shared session headers, `conversation`, and `x-grok-conv-id`, and both HTTP and Responses WebSocket routes record and reuse ephemeral session hints (`prompt_cache_key`, `x-grok-conv-id`, and `observed_session_id`) so active sessions stay sticky when multiple xAI upstreams are configured (subordinate to mandatory owner affinity). cc-lb records standard and `x-ratelimit-*` / `ratelimit-*` headers when present. For cost calculation, cc-lb refreshes live model pricing overlays from `api.x.ai` using `xai_api_key` upstreams first and falls back read-only to `xai_oauth` upstreams when no API key is configured (without disabling OAuth credentials on `401`/`403`/`429`), resolves xAI models against the LiteLLM + overlay catalog (`xai/<model>` or bare model name, `cost_source = "catalog"`) for API-equivalent virtual cost and component breakdowns, derives documented Grok Build subscription fast variants (such as `grok-4.7-build-fast`: `2x` base `grok-4.7` rates under 200k prompt tokens and `1.5x` long-context rates at or above 200k, `cost_source = "catalog"`) when no direct catalog entry exists (falling back to `provider_total` if `usage.cost_in_usd_ticks` diverges beyond tolerance, while preferring any direct catalog entry if present), and falls back to `usage.cost_in_usd_ticks` (`1e-10` USD per tick, `cost_source = "provider_total"`) when an unlisted model is absent from the catalog. When xAI server-side tools ran (`usage.num_server_side_tools_used > 0` or a positive `server_side_tool_usage` entry) or for synchronous image generation/edits (`/xai/v1/images/generations`, `/xai/v1/images/edits`), cc-lb uses `usage.cost_in_usd_ticks` exclusively (`cost_source = "provider_total"`, including explicit `0`) instead of token-only catalog rates, persists `server_side_tool_usage` and `cost_source` on request events, and fails closed to unknown cost when `cost_in_usd_ticks` is absent.

For `xai_oauth`, cc-lb reads the Grok subscription plan, account, team, and billing data when you connect or reconnect an account and on the OAuth usage poll schedule (every 60 seconds by default). These reads use the Grok CLI auxiliary host even when inference uses `api.x.ai`, perform a single non-disabling OAuth refresh retry on `401`, and treat protobuf-omitted `creditUsagePercent` in valid billing responses as `0.0` (while refusing `null`/non-finite values). An upstream with another custom host uses that host for the auxiliary reads. The requests run outside the proxy request path.

The admin web displays the reported **7d** or **1mo** window and its next reset. The weekly window shares the same display as OpenAI's 7d window. xAI has no 5h quota window. Prepaid credit and pay-as-you-go amounts appear only when reported and relevant. Pool graphs average the reported percentages across contributing accounts. When `subscription-preference` is active, it ranks `xai_oauth` candidates using the reported `7d` (`604,800s`) or `1mo` (`30d` nominal) pacing pressure with `xai_api_key` as fallback; a fresh `100%` auxiliary meter soft-demotes the OAuth candidate below `UnknownProbe` without hard-blocking it or claiming unproved overage, and this lower priority persists until reset or a newer reading shows capacity (HTTP session hints apply within the selected tier, while WebSocket hints can still prefer a warm connection). Failed auxiliary reads retain the last bound observation and cannot disable inference. Replacing an imported OAuth bundle clears the upstream's current quota readings and leaves a gap in its history until the replacement reports usage. Ordinary token refresh preserves readings. `xai_api_key` has no subscription quota. Neither xAI credential kind supports warm-up, cache keepalive, or limit reset claims.

Client compatibility, measured on 2026-12-04 with real coding-agent sessions through cc-lb:

- OMP works over HTTP with `api: openai-responses` and `baseUrl` set to `<cc-lb>/xai/v1`, on both kinds. Multi-turn sessions with tool calls, subagents, context compaction, and encrypted reasoning replay completed. Over WebSocket (`openaiResponsesWebsockets` with `preferWebsockets`), OMP stalled waiting for the next event, both through cc-lb and directly against `api.x.ai`, so keep OMP on HTTP for xAI.
- Codex CLI 0.172 is not usable with Grok reasoning models. `api.x.ai` rejects these Codex request shapes, including when cc-lb is not involved: reasoning input items with `content: null`, the `namespace` tool type (MCP servers and multi-agent), the `custom` tool type (`apply_patch`), `web_search.external_web_access`, and `tool_choice` without tools. cc-lb relays these rejections and does not rewrite request bodies.

#### Muse endpoint reference

> [!IMPORTANT]
> A Muse Code subscription (`muse_oauth`) is for the Muse Code client only. cc-lb forwards the client's identity headers but never creates them. Every other client, including SDKs, Claude Code and Codex, needs a `muse_api_key` upstream with a pay-as-you-go key.

| Upstream kind | Credential | Clients | Default `base_url` |
| --- | --- | --- | --- |
| `muse_api_key` | Pay-as-you-go Meta Model API key | Any | `https://api.meta.ai/` |
| `muse_oauth` | Muse Code subscription sign-in or imported OAuth credential | Muse Code only | `https://api.meta.ai/` |

Use `https://<cc-lb>/muse/v1` as the base URL for Muse Code and OpenAI SDKs. Use `https://<cc-lb>/muse` for Anthropic SDKs, which add `/v1/messages`. Authenticate with a cc-lb proxy key or a federated token.

| Method | Client path | API key | Subscription |
| --- | --- | --- | --- |
| POST | `/muse/v1/messages`, `/muse/v1/messages/count_tokens` | Yes | Muse Code |
| POST | `/muse/v1/responses`, `/muse/v1/responses/input_tokens` | Yes | Muse Code |
| GET, DELETE | `/muse/v1/responses/{id}` | Owner | Owner, Muse Code |
| POST | `/muse/v1/responses/{id}/cancel` | Owner | Owner, Muse Code |
| POST | `/muse/v1/chat/completions` | Yes | Muse Code |
| POST | `/muse/v1/images/generations`, `/muse/v1/images/edits` (JSON or multipart) | Yes | Muse Code |
| POST, GET | `/muse/v1/videos` | Yes | Muse Code |
| GET | `/muse/v1/videos/{id}`, `/muse/v1/videos/{id}/content` | Owner | Owner, Muse Code |
| POST, GET | `/muse/v1/files` | Yes | Muse Code |
| GET, DELETE | `/muse/v1/files/{id}` | Owner | Owner, Muse Code |
| GET | `/muse/v1/files/{id}/content` | Owner | Owner, Muse Code |
| GET | `/muse/v1/containers` | Yes | Muse Code |
| GET | `/muse/v1/containers/{id}` | Owner | Owner, Muse Code |
| POST, GET | `/muse/v1/containers/{id}/files` | Owner | Owner, Muse Code |
| GET, DELETE | `/muse/v1/containers/{id}/files/{file_id}` | Owner | Owner, Muse Code |
| GET | `/muse/v1/containers/{id}/files/{file_id}/content` | Owner | Owner, Muse Code |
| GET | `/muse/v1/models`, `/muse/v1/models/{id}`, `/muse/v1/status` | Yes | Muse Code |
| POST | `/muse/v1/asr/transcribe` (multipart) | Yes | Muse Code |
| GET (WebSocket upgrade) | `/muse/v1/asr/realtime`, `/muse/v1/voice/realtime` | Yes | Muse Code |
| POST | `/muse/v1/3d/generation` | Forwarded; subscription-only at Meta | Muse Code |
| GET | `/muse/v1/3d` | Forwarded; subscription-only at Meta | Muse Code |
| GET | `/muse/v1/3d/{id}`, `/muse/v1/3d/{id}/artifacts/{artifact_id}/content` | Owner | Owner, Muse Code |
| GET | `/muse-code/models` (also under `/muse`) | Yes | Muse Code |
| POST | `/muse-code/search`, `/muse-code/browser_open` (also under `/muse`) | Forwarded; Meta refuses search from other clients with `403` | Muse Code |

"Owner" means that the upstream which created the resource must serve the request. "Muse Code" means that a subscription can serve the route only when the request comes from Muse Code. The table shows what cc-lb can route. Meta decides whether a key or plan may use an operation. Meta rejects a Messages request with `max_tokens` below 16, although its documentation gives a minimum of 1.

All of these routes require proxy authentication, including `/muse/v1/status` and the root `/muse-code/*` routes. Muse Code drops the `/muse` prefix when it calls `/muse-code/*`, so a reverse proxy in front of cc-lb must allow both. Other `/muse/*` operations return `404`, including `/muse/v1/responses/compact` and a WebSocket upgrade on `/muse/v1/responses`. Local errors use the Anthropic format under `/muse/v1/messages` and the OpenAI format elsewhere. Unscoped `/v1/*` routes never select a Muse upstream.

##### Muse Code subscriptions

cc-lb considers a `muse_oauth` upstream only when `x-client-id` starts with `tbh:` and `user-agent` starts with `muse-`, as Muse Code sends them. This check selects candidates; it does not prove that the client is genuine. If only subscriptions could serve another client's request, cc-lb returns this `403` without contacting Meta:

- type `permission_error`
- code `muse_subscription_requires_muse_code`
- a message that asks the operator to add a pay-as-you-go API-key upstream

No setting disables this rule. Do not add Muse Code headers to another client or in a shape plugin to get past it. Meta limits the subscription credential to [use with Muse Code only](https://dev.meta.ai/docs/muse-code/subscriptions#about), and you are responsible for following Meta's terms. Its documentation does not address pooling subscriptions between users.

cc-lb passes `user-agent`, `x-client-id`, `x-tbh-*`, `x-meta-ai-gateway-session-id`, `traceparent`, `x-fb-routing-control` and `x-api-version` through as received. It does not add a missing header. If Meta answers `403` with code `client_attestation_denied`, the client receives that response unchanged. cc-lb does not retry it, fail over, or mark the credential as rejected.

A key copied from Muse Code can be a subscription key. It has the same format as a pay-as-you-go key, so cc-lb accepts it for `muse_api_key`. After Meta refuses it for attestation, the key's access state shows `subscription_only`. Create a separate key in the Model API dashboard for other clients.

In our tests on December 22, 2026, Meta refused these operations for a subscription key, both through cc-lb and directly: Messages and Chat Completions generation (`403 client_attestation_denied`), background Responses (`400`), realtime voice (close `1011`) and SAM segmentation (`429`). We had no pay-as-you-go key, so only tests against a fake upstream cover them.

Subscriptions default to Meta's [Contributor mode](https://dev.meta.ai/docs/muse-code/subscriptions#contributor-mode), which lets Meta use content for training. Review this setting before you connect an account. We have not verified which account's setting applies when a pooled subscription serves another user's Muse Code session.

##### Owned resources

Responses, files, containers, videos and 3D jobs belong to the principal and upstream that created them. A request that references one never fails over. cc-lb rejects a reference the principal does not own before it contacts Meta. An unknown ID or another principal's ID returns `404` in the request path and `409` in the body, including token-count bodies. IDs from different upstreams also return `409`.

Meta's list routes return every resource in the account. cc-lb removes resources that the calling principal does not own, and it does not expose their IDs through pagination fields. A page can therefore contain fewer items than `limit`, or none, while `has_more` is `true`. Follow the returned cursor. If more than one upstream could answer a list request, cc-lb rejects it instead of choosing one.

##### Voice and transcription WebSockets

Authenticate the upgrade to cc-lb with HTTP headers. Send Meta's normal JSON handshake as the first frame, within 10 seconds for `/asr/realtime` or 30 seconds for `/voice/realtime`. You can omit its `authorization` object. If it is present, cc-lb discards it and never forwards or logs it. cc-lb adds the upstream credential in Meta's format. A later text frame with an `authorization` field closes the connection with code `1008`.

Other text and binary frames, and close codes, pass through. The connection stays on one upstream and does not fail over.

##### Errors, limits and recovery

- `401 invalid_api_key` excludes a `muse_api_key` upstream until you replace the key or a recheck succeeds. For `muse_oauth`, cc-lb repeats the key exchange once and retries once. If that fails with `401`, reconnect the account.
- `402` excludes a `muse_api_key` upstream with reason `muse_billing_error`. After about 5 minutes, a worker sends `GET /v1/models`, which is not billed. A valid list lifts the stop, and the next client request shows whether billing works. Another `402` restores the stop, and later checks wait about 30 minutes, 2 hours, then 6 hours. The schedule starts over after 6 hours without a new stop, when you change the key or destination, or when you run **Re-check**. A `401` during the check marks the key invalid. Any other failure keeps the stop and retries later.
- **Re-check** sends `GET /v1/models` and a free token count. It clears an invalid-key exclusion when Meta accepts the key for the model list, and makes a billing check due immediately. cc-lb never sends a generation request to check a Muse key.
- `403 client_attestation_denied`, from client traffic or **Re-check**, marks an API key `subscription_only` but does not exclude it. The mark stays until you replace the key.
- `429` can move an unpinned request to another upstream and honors `Retry-After`.
- `503` counts as overload. An unpinned request can move to another upstream before the response starts.
- `504 gateway_timeout` is not retried because Meta may still be processing the request.

After a stream starts, cc-lb relays its errors and records the failure without replaying the request.

##### Usage, cost and quota

Text costs use the `meta/<model>` catalog rates. Other operations use Meta's published unit prices for returned images, video seconds, audio seconds, voice session time, segmented images or frames, and web searches. A subscription request shows its API-equivalent cost, not a charge. Admin API request events report these non-token quantities in the `media_usage` object.

cc-lb records the cost of a video or background Response when a later request first observes its final usage. It records the cost once, for the principal that created the job. A job that nobody polls has no recorded cost. See [asynchronous Muse jobs](./consistency-contract.md#asynchronous-muse-jobs).

Cost stays unknown when Meta does not report enough data. Examples are plain-text transcription, a voice session that delegates to another model, some `muse-ember-1.0` continuations near the 200,000-token price boundary, and code interpreter use after January 15, 2027, 23:59 UTC. For Messages, cc-lb treats cached tokens as part of `input_tokens`, based on Meta's pricing page; we have not confirmed this with live traffic.

`muse_oauth` reports a five-hour window (`muse_5h`) and a weekly window (`muse_7d`). cc-lb reads them when you connect the account, on the OAuth usage schedule, and from `response.subscription_usage` stream events. With `subscription-preference`, eligible subscriptions come before `muse_api_key`. At 100% of either window, new generation skips the subscription until the reset. Requests for resources it owns still use it.

Session affinity uses `x-tbh-root-session-id` first, so a Muse Code session and its child agents can stay on one upstream and reuse Meta's automatic prefix cache.

`muse_oauth` supports opt-in [warm-up](./upstream-warmup.md); `muse_api_key` does not. Neither Muse kind supports cache keepalive, limit resets, workspaces, organization usage reports or workload identity federation. For `muse_api_key`, the admin API rejects warm-up with `400 warmup_unsupported_kind`, or `400 warmup_unsupported_for_kind` for fire-now, and rejects limit resets on `muse_oauth` with `limit_reset_unsupported_kind`.

See [ADR 0020](./adr/0020-muse-provider.md) for the evidence, design decisions and unverified behavior.

#### Unsupported operations and body limits

An unsupported operation under a provider prefix returns HTTP **404**, with a provider-shaped `operation_not_supported` error and the message `<method> <canonical-path> is not supported by cc-lb yet`. It produces one terminal request event after authentication, without selecting an upstream. Scoped Gemini Live WebSocket handshakes follow the same rule. Unprefixed unsupported paths retain their previous rejection behavior.

Multipart audio transcription/translation and image edit/variation requests use `files_body_cap_bytes`; other supported HTTP operations use `messages_body_cap_bytes`. Bodies and provider-owned state are forwarded without rewriting. Model catalogs and model-less default moderation requests still pass through key/principal, rate, and concurrency admission rather than requiring a fabricated model id.

OpenAI Responses `POST` requests accept identity bodies and authenticated `Content-Encoding: zstd` bodies on `/v1/responses` and `/openai/v1/responses`. The compressed input is bounded by `messages_body_cap_bytes`; the decoded body is bounded by the same cap. Malformed, truncated, checksum-invalid, stacked, duplicate, or unsupported encodings return `400 invalid_request_error` without upstream dispatch. A decoded body over the cap returns `413`. Authentication runs before the proxy reads or decodes the body.

#### OpenAI Responses WebSocket continuation and errors

An unstored response id belongs to its live WebSocket connection. Reusable reasoning
`encrypted_content` remains pinned to its upstream across WebSocket and HTTP requests,
including `store:false` turns. cc-lb records reasoning from `response.output_item.done`
and later response snapshots before forwarding those events. Existing SHA-256 affinity
rows keep their storage format.

A durable `previous_response_id` (on HTTP, or on a WebSocket turn whose id the live connection
does not own) must itself resolve to an upstream that owns it for the authenticated principal.
Other matched state in the same request, such as a `conversation` or reasoning
`encrypted_content`, never authorizes the continuation or binds the unknown id to the caller:
the request returns `409` before dispatch (`400 previous_response_not_found` on an OAuth-only
or Codex-backend WebSocket, so Codex resends its context).

A live `previous_response_id` does not override another upstream's reasoning ownership:
conflicting owners return `400 upstream_affinity_unavailable`; unknown, unavailable, or
epoch-mismatched owners return `409` (while affinity storage or persistence failures return `503`),
except for `reasoning.encrypted_content`-only recovery when `previous_response_id`,
`conversation`, `compaction`, and `compaction_summary` are absent or empty:
- When `[upstream_affinity] unknown_openai_reasoning = "hybrid"` (the default), unknown
  `reasoning.encrypted_content` (or unmatched pending `reasoning` items on a resolved owner)
  strips upfront across multiple eligible OpenAI upstreams, or tries verbatim first on a
  single eligible upstream or resolved owner and retries once on the same upstream if
  `invalid_encrypted_content` occurs before any response frame is emitted.
- When `[upstream_affinity] unavailable_openai_reasoning_owner = "strip_and_failover"` (the default),
  if the recorded owner upstream is disabled, quota-exhausted (`subscription_hard_blocked`), or
  fails before a response starts (`429`, `401` after refresh, signer failure, or open circuit
  breaker), connection-free `reasoning.encrypted_content` items are stripped and routed to another
  healthy non-exhausted eligible OpenAI upstream when one exists (preserving the owner's real `429`
  response when no replacement exists, or `409` if the owner cannot route). For Codex backend
  WebSocket chained `previous_response_id` turns (`store != true`, with `conversation`,
  `compaction`, and account-owned references absent), exhaustion or a pre-`response.created` `429`/
  availability failure when a healthy OAuth replacement exists evicts the owner and returns `400
  previous_response_not_found` so Codex replays full history onto the replacement; public
  `/v1/responses` does not synthesize `previous_response_not_found` on `429`. When a later
  OpenAI Responses turn carries `reasoning.encrypted_content` items from both an earlier
  failed-over owner and the current surviving owner (with no `previous_response_id`,
  `conversation`, `compaction`, or account-owned references), cc-lb selects the surviving
  eligible owner, strips stale items from earlier owners, and keeps the surviving owner's
  reasoning verbatim.

Client close frames receive a matching close reply. When an OpenAI provider connection fails
or sends an error that cannot be assigned to a response, cc-lb retires that provider
connection. A native connection error that affects in-flight turns is forwarded unchanged
once. If no turn is affected, nothing is sent downstream, and the downstream connection
remains available for new turns on a fresh provider connection. xAI sessions are pinned to
one provider connection and close when it is lost. A connection-ending provider error, such
as `websocket_connection_limit_reached`, or the error for a malformed frame, is sent before
that close. A plain disconnect sends errors only for
in-flight turns, so an idle xAI session closes without an error frame.

#### OpenAI Responses streaming failures

Before a streaming `POST /v1/responses` response starts, a proxy-generated failure returns the route's provider-shaped JSON error envelope with the matching error status (500, 502, or 503). After streaming has begun, the HTTP status remains `200`, and a proxy-generated failure is sent as a `response.failed` SSE event. Its payload includes `sequence_number` and a failed `response` with safe `error.code` and `error.message`, plus the observed response id when one is known.

If an OpenAI Responses SSE body ends cleanly before `response.completed`, `response.incomplete`, `response.failed`, or another terminal event, cc-lb records `upstream_response_incomplete` and appends one `response.failed` event. Provider-reported usage remains authoritative, and existing provider errors retain precedence.

An emitted provider failure keeps precedence over later upstream faults. Response transforms determine which terminal the client actually receives. SSE responses use streaming HTTP framing instead of forwarding an upstream `Content-Length`, so local failures or suppressed malformed suffixes cannot leave an incomplete fixed-length body. Passthrough payload bytes and their content encoding remain unchanged.

#### OpenAI Chat Completions stream endings

For `/openai/v1/chat/completions`, clean SSE EOF succeeds after a finished choice (`finish_reason`) or a fully delimited `data: [DONE]` event. EOF before either signal records `upstream_stream_error` with `upstream_response_incomplete`. When cc-lb emits the SSE bytes (identity passthrough or decoded transformation), it appends one native Chat-compatible `event: error` with an `api_error` payload, after committing the failed completion. Already-forwarded content and HTTP `200` remain unchanged. Compressed raw passthrough keeps its original encoding and bytes; the incomplete outcome is recorded without appending a plaintext frame.

A transport body fault after an emitted, fully delimited `[DONE]` can complete successfully with a body-end warning under the existing emitter, framing, and error-precedence checks. A finished choice alone does not permit this: an `include_usage` stream may still have a usage-only chunk before `[DONE]`. Provider-reported usage is preserved, and missing usage or cost remains unknown. Provider errors and existing decode, framing, transform, affinity, and cancellation rules retain precedence.

Final usage from a failed Chat stream uses the same bounded assembler overflow as completion events; progress snapshots remain best-effort. This preserves the existing nonblocking request path and overflow limits.

### Request events API

The authenticated request-event endpoints accept the same filters:

- `GET /admin/v1/events/recent`
- `GET /admin/v1/events/histogram`
- `GET /admin/v1/events/delta`
- `GET /admin/v1/events/stream`

`/admin/v1/events/histogram` splits each bucket into `client_error_count` (4xx), `server_error_count` (5xx) and `failed_count` (everything `status_class=errors` matches). `GET /admin/v1/events/oldest` returns when the stored history begins, as `ts_ms`.

`/admin/v1/events/recent` searches for up to about three seconds and returns the newest matches first. If time runs out before the page is full or the range ends, the response sets `searched_to_ts_ms`: every match at or after that time is in `events`. Send the value back as `until_ts_ms`, without `until_event_id`, to search older events. When the field is `null`, a page shorter than `limit` means nothing older matches.

Use `harness` to select a client family and `harness_session_id` to follow its logical session. Include `principal_id` and `harness` when following a session to avoid collisions across callers or clients. `thread_id` still matches the complete request thread exactly. `request_kind` matches the observed task, falling back to the stored kind on older rows. Use `missing_identity=harness`, `session`, or `kind` to investigate gaps. The harness filter for missing data includes ambiguous and historical requests.

The optional `harness_identity` object records the detection outcome (`identified`, `ambiguous`, or `unknown`), available client name and version, logical session, thread and parent thread, API conversation, session role, task kind, and evidence sources. A side session can issue a title or recap request. The session role and task kind describe those two facts independently. Routing uses the original request identity. [Cache renewal](cache-keepalive-operator.md) follows the individual task or agent. Kind reflects the current request, so a later turn without a delegation marker can appear as main or unknown after compaction. Historical rows retain their recorded classifications.

`event_kind` selects one or more effective event kinds. The HTTP query accepts either a comma-separated value or repeated keys; both forms combine into one set:

```text
event_kind=messages,openai_responses
event_kind=messages&event_kind=openai_responses
```

`event_kind=audio` also selects `gemini_generate_content` and Gemini-served `chat_completions` and `embeddings` rows that carry `audio_activity` (`live`, `transcription`, `translation`, `speech_synthesis`, or `understanding`). `input_audio_tokens`, `cache_read_audio_tokens`, `tool_use_prompt_audio_tokens`, and `output_audio_tokens` are subsets of the matching totals. An absent field was not reported; `0` was reported as zero. `first_meaningful_output_ms` measures a Live session from the first client content to the first model text, speech, or transcript.

The filter applies to retained rows, histogram buckets, SSE backfill, and live partial and final updates. A repeated or comma-separated value with any unknown or empty entry returns `400 {"error":"invalid_event_kind"}`. An omitted `event_kind` keeps the default that excludes cache-keepalive renewal events. Supplying `event_kind` makes renewal an explicit effective kind, while `source_kind` remains conjunctive when both filters are present.

`providers` selects events by the upstream's provider. An event with no selected upstream uses `ingress_provider`, the provider that owns the requested route. Older events have no `ingress_provider`, so cc-lb infers the provider from `event_kind`.

### Responses WebSocket gateway

`GET /v1/responses` authenticates the proxy client before returning `101`.
The provider connection opens lazily after a supported `response.create` has
passed current client-key, principal, model, operation, owner-affinity, and quota
checks. A revoked key or disabled principal can therefore block a later turn on
an already-open client connection. Provider connection failures after `101`
arrive as WebSocket errors or connection closure, not a new HTTP response.
Responses WebSocket admission uses an upstream-scoped circuit breaker keyed by the stable upstream UUID, shared with HTTP requests to the same upstream, with the same failure policy as HTTP requests. Provider `5xx` responses, transport failures, and timeouts count toward that breaker; `4xx` and other non-`5xx` handshake responses do not. Handshake errors use a generic `upstream_unavailable` error code while preserving the provider HTTP status. Before upgrade, that status and safe allowlisted `Retry-After`, `x-ratelimit-*`, `anthropic-ratelimit-*`, and `ratelimit-*` headers are returned as HTTP response status and headers; after upgrade, the status is preserved in the WebSocket error, with any non-empty allowlisted headers under a top-level JSON `headers` object. An open local breaker returns a generic `502 upstream_unavailable` error. Once a provider connection owns a response (after `response.queued`, `response.created`, or `response.in_progress` is emitted), failures close it without reconnecting or failing over. Local admission rejections do not trigger pre-dispatch recovery. Before a response begins on a healthy replacement path: pre-dispatch recovery (`fail_dispatch_with_recovery`) handles upstream `429` and `401` errors, signing failures (`upstream_signing_failed`), open circuit breakers, and connect/preparation failures — evicting Codex backend `previous_response_id` owners (`store != true`, with `conversation`, `compaction`, and account-owned references absent) with `400 previous_response_not_found` when a healthy OAuth replacement exists, or stripping unavailable `reasoning.encrypted_content` under `[upstream_affinity] unavailable_openai_reasoning_owner = "strip_and_failover"` (default) when slot capacity or a reusable/coalescable socket permits. Separately, on an already-open provider socket before `response.queued`, `response.created`, `response.in_progress`, or any forwarded provider frame, provider rate/usage-limit `error` frames (`429`) can retire an idle failed socket and re-dispatch eligible unchained turns (including `reasoning.encrypted_content`-only turns under `strip_and_failover` and ordinary unpinned turns without account-owned references) when slot capacity or a reusable/coalescable socket permits, or evict Codex backend `previous_response_id` owners with `400 previous_response_not_found` when a healthy OAuth replacement exists; otherwise the original provider `429` is relayed unchanged. Under `"fail_closed"`, when no slot or replacement exists, or on public `/v1/responses` continuations, failures remain pinned without failing over. If all provider connections, active turns, and live response owners on an OAuth session upstream close, subsequent independent full-history turns on the downstream socket can select another eligible upstream, while continuations referencing an unavailable `previous_response_id` continue to return `400 previous_response_not_found`.

Pre-dispatch Responses WebSocket candidate failover tries at most 3 distinct upstream attempts within a 30 s total connect budget (15 s per-attempt timeout covering setup, lazy OAuth refresh cancellation-safety waits, and the upstream handshake; OpenAI Realtime and Gemini Live keep their 30 s connect timeout). Candidates whose upstream-scoped local circuit breaker is already open or whose unpinned fallback subscription quota is freshly exhausted are skipped immediately without consuming a connect attempt slot, and on public `/v1/responses` the final attempt is reserved for an eligible API-key candidate when one remains (while native Codex remains OAuth-only).

Ordinary `response.create` messages require an explicit, non-empty `model`.
cc-lb does not infer a missing model from a stored prompt or an account default.
Steering auto-successors inherit the parent turn's model. This is a bounded
generation gateway; support for the upgrade does not imply support for every
Responses operation or model-inheritance form.

Independent full-history turns can select another eligible upstream.
Active continuations and responses that have begun emitting events stay on the
exact provider connection that owns their state; stored `previous_response_id`
continuations (non-Codex or on Codex with `store: true`), `conversation`,
`compaction`, `compaction_summary`, public `/v1/responses` continuations, and
`"fail_closed"` requests never fail over across accounts, while reasoning-owner
recovery, Codex `previous_response_id` eviction, and open-socket live `429`
retries also reject failover when non-reasoning account-owned references (such
as `file_id` or `vector_store_ids`) are present (whereas an unpinned initial turn
on public `/v1/responses` carrying only an unbound `file_id` without durable
affinity keys can still advance across eligible API-key candidates on
pre-dispatch handshake failure). API-key-owned reasoning recovery and open-socket
live `429` retries after an API-key upstream admitted an unchained `store: true`
turn restrict replacement upstreams to API-key upstreams rather than downgrading
to OAuth (whereas initial pre-dispatch candidate failover on public
`/v1/responses` for an ordinary unpinned `store: true` turn without API-key-only
features can still fall through to an OAuth candidate under `store`
compatibility normalization), and eligible pre-response recovery follows the
bounded contract above. Stored response and conversation
references retain their durable upstream affinity. Work is FIFO within each lane,
while independent lanes can run in parallel. Existing request-body caps and the
WebSocket bulkhead bound buffered work and provider connections.

Response identity is bound before forwarding `response.queued`,
`response.created`, or `response.in_progress`. WebSocket response ids from
`store: false` turns remain connection-local instead of creating new durable
response-id bindings. Conversation ownership remains durable independently of
that flag. The HTTP response-id behavior described above is unchanged.

The gateway parses control messages once and forwards ordinary deltas unchanged,
without rewriting them as SSE or reserializing the client request body. Client
`response.interrupt` control frames are forwarded unchanged to the provider
WebSocket connection that owns the target `response_id` after verifying
principal and optional lane ownership, without creating a new turn or failing
over, and provider `response.interrupt.accepted` / `response.interrupt.failed`
acknowledgements are relayed back to the client. Closing or disconnecting
still cancels active turns; cc-lb does not add a `response.cancel` wire
operation. A terminal turn releases its concurrent slot immediately.
Measured usage, including a reported numeric zero, is reconciled once by the
background accounting worker even on an unsuccessful turn. Without measured
usage, the reservation is refunded once; `null` or an empty usage object alone
does not count as measured usage. Existing request and trace identifiers
correlate turn events without new database fields.

On `/v1/responses` WebSocket turns, a clean provider `response.incomplete` event
with an absent or `null` `response.error` completes the turn with
`outcome="completed"` and reconciles observed usage as complete. The assigned
upstream signer scrubs any non-empty `incomplete_details.reason` before redaction
and bounding; the credential-scrubbed, redacted, bounded reason is recorded under
`upstream_stream_warning_type="response.incomplete"` and
`upstream_stream_warning_message`. Explicit non-null `response.error` objects,
`response.failed` frames, and attributed `type: "error"` frames (reading top-level `error.code`, `error.type`, and `error.message` with credential scrubbing) remain upstream provider errors. When an upstream emits an attributed `type: "error"` frame followed by `response.failed` for the same `response_id`, cc-lb settles the turn once (capturing usage and running the original turn's response transform hook on `response.failed`, or settling after a bounded 2 s timeout / connection close) while preserving forwarding and keeping queued successor turns isolated; if an upstream emits a statusless in-response `type: "error"` and closes its WebSocket before sending `response.failed`, cc-lb emits a `502 upstream_connection_closed` error frame.
`cc_lb_stream_terminations_total` attributes turns to their assigned upstream
name, using `"unknown"` only when a dispatched turn fails before upstream
assignment.

### Generation usage accounting

Gemini GenerateContent's normalized output count is `candidatesTokenCount + thoughtsTokenCount`.
The reasoning count remains available as a subset of that normalized output;
cost and limit accounting must not add it again. Repeated cumulative GenerateContent
usage snapshots replace the previous counts instead of accumulating them. The
GenerateContent SSE accumulator retains the last component when a field is missing or `null`.

Native Gemini generation requests accept both `service_tier` and `serviceTier`
for routing and cost reservations; `service_tier` takes precedence when both
appear. A blank selected tier is absent from Gemini metadata; a non-blank
tier keeps its original bytes. The original request bytes are forwarded unchanged. Completed-request
costs use the observed `usageMetadata.serviceTier` or `service_tier`, including
wrapped `response.usageMetadata`; the requested tier never substitutes for a
missing response tier.

Request history recognizes both `generationConfig.thinkingConfig.thinkingLevel`
and the native SDK spelling `generationConfig.thinkingConfig.thinking_level` as
optional `thinking_level` metadata. It likewise recognizes `thinkingBudget` and
`thinking_budget` as optional `thinking_budget_tokens` metadata. CamelCase takes
precedence when both leaf aliases are present, including when that value is
malformed. Non-empty levels up to 64 bytes retain their original casing.
Thinking level does not affect routing or token accounting.

The existing cache-input subtraction is unchanged: reported cache-read tokens
are counted separately from uncached input. OpenAI and Anthropic output already
includes reasoning or thinking tokens, so their output counts are unchanged.

Completed request costs price uncached input, cached reads, and output as
disjoint token sets. OpenAI and Gemini cached-read rates come from their native
catalog entries, including published service-tier and context-threshold rates;
they do not fall back to Anthropic cache rates. Positive cached usage without
an applicable rate leaves actual request costs unknown. A published zero rate
remains a known zero, and a request with no cached usage does not require a
cached-read rate.

Gemini audio input, cached audio, and audio output use their own catalog rates.
When those rates differ from the text rates and the provider did not report a
modality split, the cost is unknown, not zero.

Requests use the serving platform's own catalog row first, and the other
platform's row only when there is none. The catalog's unqualified row for the
model can fill a missing rate on either platform. A stated rate is never
replaced. If the platform's own rates do not cover the request's service tier,
cc-lb uses the standard rate, or half of it for batch, even when the other
platform publishes a tier rate. The cost can then be too high, for example
Vertex flex on Gemini 4, or too low, for example Vertex priority on Gemini 3.8
Flash TTS. The regional surcharge applies only to Vertex. A scheduled price
change applies by the time a request or Live session ends: all of its usage is
priced at the rates in effect at that moment.

Requests and cache keep-alive renewals routed to an `openai_oauth` upstream
still read shared Standard (`1x`) and matching rates from the catalog, but
apply subscription-specific rules where Codex billing differs from OpenAI API
keys:

- **Speed tiers (`IncludedEstimated` or unknown/ambiguous funding)**: Included
  subscription usage — and any `openai_oauth` request, pre-dispatch
  limit reservation, or renewal whose funding is absent, unmatched, or
  ambiguous across responses — scales the catalog's Standard rate by
  documented subscription multipliers (`2.5x` Fast on `gpt-6.1-sol`,
  `gpt-6.1-terra`, `gpt-6-astra`, `gpt-6-sol`, and `gpt-6-luna`; `6x` Ultrafast
  on `gpt-6.2-astra` and `gpt-6.2-sol`; `8x` Ultrafast on `gpt-6-astra` and
  `gpt-6.1-sol`). Fast mode (`priority`/`fast`) on `gpt-6.2-astra` and
  `gpt-6.2-sol` (`2x`) matches API pricing and reads directly from the catalog.
- **Credits overage (`CreditsEstimated`)**: When a successful response's Codex
  quota headers or matched `codex.rate_limits` WebSocket frame establish credit
  overage, `openai_oauth` pricing uses the catalog's API tier rates directly.
  In multi-choice OpenAI Chat (`n > 1`) fan-outs, each call slice uses its own
  response funding evidence rather than inheriting request-level credits when
  responses mix or omit quota headers.
- **Long-context thresholds**: `above_*_tokens` threshold bands are skipped for
  all `openai_oauth` subscriptions across all plans (both included usage and
  credits overage, across all models); API-key traffic keeps catalog threshold
  bands.
- **Cache writes**: `openai_oauth` upstreams price reported cache-write tokens —
  including aggregate-only `cache_write_tokens` totals when the provider omits
  per-TTL splits — at `1x` the effective input rate rather than separate
  `1.25x`/`2.5x` API surcharges.

When a completed request's actual cost is unknown, managed-key limit accounting
finalizes its original admitted estimate as CostUsd liability. Request and token
usage still settle once, and concurrency is released. The request's actual-cost
fields remain empty. If no estimate was available and no CostUsd limit applied,
only measured request/token usage is added; the monetary accumulator is unchanged.
No unavailable cost is reported as a known zero, and finalized rows are not
re-priced later.

Keep-alive renewals retain their token usage, hit identity, and history when
actual cost is unavailable; their monetary PNL stays unknown. An automatic
storage upgrade records price availability separately from signed cost values
and preserves existing renewal costs as known.

Dashboard rollups preserve price completeness separately from cost totals.
The optional `pricing_completeness` field is one of `priced`, `known_zero`,
`partial`, `unpriced`, `unmetered`, or `unknown`. Nonempty local summaries and
buckets also include `priced_request_count`, `unpriced_request_count`, and
`unmetered_request_count`, with explicit zeros for unused categories.
Empty summaries and buckets omit all four fields. Estimated API-key month
totals carry these fields; provider-reported organization usage does not.

`known_zero` means a recorded price produced zero cost. `unmetered` requires
complete classification with no billable usage. `unpriced` means classified
billable usage lacks a price. An unclassified remainder makes the result
`partial` only when there is a priced request or positive recorded cost;
otherwise it is `unknown`, even with zero recorded tokens and cost or a mix
of only unpriced and unmetered requests. Known positive subtotals stay visible,
and a priced zero with an unclassified remainder is still partial.
The UI displays `unpriced` and `unknown` as a dash with `List price unavailable`
or `Price unknown`. A partial aggregate shows the plain known sum plus
`N unpriced` or `Partly priced`. A leading `+` marks a single request whose
total is missing, never a sum.
Indeterminate amounts do not contribute a fabricated zero to cost shares.

Storage upgrades add zero-default classification counters; ordinary rollup
ingestion updates them with the same request, token, cost and checkpoint
transaction. Existing rollup totals receive no historical pricing
classification, even when raw events remain. Old workers can add totals
without classification and leave new gaps. Updating all workers prevents new
gaps but never repairs existing ones. Old readers may still show unknown
amounts as zero, so readers also need the upgrade.

The independent historical category-cost backfill remains unchanged.
Dashboard validators include a semantics version, the ingestion checkpoint
and that category-cost cursor; old semantics invalidate cached responses
without new traffic. There is no pricing-classification recovery cursor.
Gemini model-identity merges preserve available counters and known totals;
any remaining classification gap stays subject to the same conservative rule.
Scheduled OpenAI Responses renewals record canonical uncached `input_tokens`
and `Option` native cache-write counters matching foreground requests.
Effective-write totals retain available evidence and native-write lower
bounds, without promising exact reconstruction for historical rollups.


Before dispatch, Anthropic Messages limit admission estimates text and metadata
string bytes at one token per four bytes, plus 4,784 tokens per recognized native
`image` block in message content, including images inside `tool_result.content`.
The allowance replaces only the image's base64 payload, URL, or file-ID reference
in the string-byte estimate; other metadata still counts. A single 4,000-token
floor applies to the combined request input, including images. This input estimate
is used for both input-token and total-token admission.

With resolved local prompt-cache breakpoints, cost reservations price disjoint
cache-prefix and uncached-tail regions measured on that same admission basis.
The request floor applies once; any deficit belongs to the uncached tail. The
tail uses the input rate. The prefix through the deepest requested 1-hour
breakpoint uses the highest of the input, 5-minute write, cache-read, and twice
the active input rate; the remaining local prefix uses the highest of the input,
5-minute write, and cache-read rates. Optional absent catalog rates are ignored,
but the derived 1-hour rate still applies. Rates follow the active service tier;
the price band uses the request's input counted once. No warm hit is assumed.
The existing opaque-cache worst-case allowance applies only when no local
breakpoint resolves, including the existing fallback for unresolved markers.
Resolved local breakpoints keep precedence even when an opaque marker is present.
Only references to provider-held content outside the body are opaque:
`previous_response_id`, `conversation`, `container`, and Gemini `cachedContent`.
Request-level hints (`prompt_cache_key`, `prompt_cache_options`, and
`prompt_cache_retention`) cache part of the request's own input. Without a
resolved local breakpoint, the body input estimate is priced at the highest
rate a body token can settle at: the image-aware input rate, the 5-minute write
and cache-read rates, and, outside ChatGPT subscription upstreams, the 12-hour
write rate (2.5 times input), instead of the opaque bound. A hint next to
provider-held input that the body cannot size, such as a stored `prompt`,
`item_reference`, `file_id`, `comparison_response_id`, or a container or
vector-store reference, keeps the opaque bound.

Native OpenAI Responses `input_image`, Chat Completions `image_url`, and Gemini
image `inlineData`/`fileData` parts use provider-specific image quantities
independent of payload or reference length. Gemini OpenAI-compatible Chat uses
Gemini quantities. Recognition follows native content positions; arbitrary
tool arguments and MIME parts other than images and Gemini audio keep their
existing estimates. Only the
recognized image's payload/reference strings are excluded; sibling metadata
still counts.

For inline Base64 images, cc-lb uses bounded 4,096-byte header inspection to
read positive PNG, JPEG, GIF, or WebP dimensions. It does not decode pixels,
fetch URLs or files, or make a provider call. Unsupported formats, malformed or
truncated headers, and remote/file references use the unavailable-dimensions
policy below. An image remains an image even when its dimensions are unavailable.

Gemini audio parts are estimated by duration, not payload length. The rate is 25
tokens per second for transcription and translation models, and for Gemini 4 and
3.8 models on Vertex; otherwise it is 32. cc-lb reads only headers of PCM, WAV,
FLAC, AIFF, Ogg, MP4 and MP3 data. Other inline audio counts as the longest
duration its size allows at 6 kbit/s. A file reference has no readable duration,
so a request with any such file reserves 1,048,576 tokens once. Embedding
requests use the 180-second model limit instead. `audioMetadata` offsets lower
the estimate only on models that document clipping, and never for `countTokens`.

OpenAI quantities follow the model-specific rules in
[Images and vision](https://developers.openai.com/api/docs/guides/images-vision#calculating-costs):

- Tile-based models use their own base and per-tile coefficients. `low` uses
  only the base; `high` and `auto` resize within 2048 pixels, then reduce a
  shortest side above 768 pixels before counting 512-pixel tiles. For `gpt-4.1`,
  `low` contributes 85 tokens and a 1024x1024 image at `high` contributes 765.
- Patch-based models use 32-pixel patches, the selected model/detail's
  dimension and patch budgets, and its multiplier, rounded up. `low`, `high`,
  `original`, and `auto` are model-specific; `low` need not be the cheapest,
  and `auto` can select `original` sizing.
- Only explicit known model and snapshot entries select these rules. Omitted
  `detail` means `auto`. A known model with unsupported or malformed `detail`
  uses the largest quantity among its supported details, or the largest
  supported-detail ceiling when dimensions are unavailable. With a supported
  detail but unavailable dimensions, its model/detail ceiling applies.
  Unknown OpenAI models receive 73,800 admission tokens per image.

Known Gemini 1.x and 2.x models use the rough crop rule from the
[image token guide](https://ai.google.dev/gemini-api/docs/image-understanding#token-calculation).
Images with both dimensions at most 384 pixels use 258 tokens. Otherwise, with
positive width `w` and height `h`, the crop unit is `floor(min(w, h) * 2 / 3)`;
the estimate is `ceil(w / crop) * ceil(h / crop) * 258`. A zero crop unit
counts as unavailable dimensions. Unknown Gemini models and known pre-3 models
without usable dimensions receive 65,536 admission tokens per image. This
allowance does not cap quantities calculated from known dimensions.

Known Gemini 3 and 4 models use the
[media-resolution table](https://ai.google.dev/gemini-api/docs/media-resolution#token-counts)
regardless of image dimensions:

| Image resolution | Admission tokens per image |
|---|---:|
| Omitted or `unspecified` | 1,120 |
| `low` | 280 |
| `medium` | 560 |
| `high` | 1,120 |
| `ultra_high` | 2,240 |
| Present but malformed or unsupported | 2,240 |

A per-part resolution overrides the request's generation configuration.
Resolution accepts a string or an object with `level`, using short names or
`MEDIA_RESOLUTION_*` values.

These are approximate pre-dispatch admission policies. The 73,800 and 65,536
fallbacks are explicit local allowances, not exact billing quantities or global
provider maxima. Image estimates can over-reserve, and provider-specific
overhead can exceed an allowance. A single 4,000-token floor applies to the
combined text, metadata, and image input for input-token and total-token
admission; it is not applied per image. Reservations that cannot fit still
reject before dispatch.

Anthropic's 4,784-token allowance and cache-region accounting above are
unchanged. Text, tools, documents, and other non-image content retain their
existing estimates. Provider-reported usage remains authoritative for
reconciliation and actual accounting. The existing conservative generic/image
rate maximum for image-rate CostUsd admission is unchanged, as are actual
image-rate pricing, routing, and forwarded request bytes.

See [Overview](#overview) for local HTTP limit rejection and retry behavior.

The [Admin consistency contract](consistency-contract.md) lists what each admin response guarantees about persistence, audit records, the routing-view rebuild, and convergence across replicas.

### Local proxy key files

If an operator keeps a local proxy client key file such as `~/.config/cc-lb/proxy-key`, treat it as a client-side cache of the plaintext key returned once by `POST /admin/v1/principals/{id}/keys`. Rotating a managed key is a two-step lifecycle: issue the replacement key, update the local key file atomically with mode `0600`, verify the proxy request path with the new key, then revoke the old key through the admin API. The server never rewrites operator key files automatically.

### Upstreams API

| Method | Path | Auth | Request Body | Response Body | Error Codes |
|---|---|---|---|---|---|
| POST | `/admin/v1/upstreams` | Bearer | UpstreamCreateBody | UpstreamResponse | `conflict`, `invalid_location`, `invalid_input` |
| GET | `/admin/v1/upstreams` | Bearer | None | List of UpstreamResponse | None |
| GET | `/admin/v1/upstreams/{id}` | Bearer | None | UpstreamResponse | `upstream_not_found` |
| PUT | `/admin/v1/upstreams/{id}` | Bearer + `If-Match` | UpstreamUpdateBody | UpstreamResponse | `if_match_required`, `stale_revision`, `upstream_not_found`, `invalid_input`, remediation codes |
| PATCH | `/admin/v1/upstreams/{id}` | Bearer + `If-Match` | UpstreamPatchBody (`enabled`, `warmup_enabled`, `name`, ...) | UpstreamResponse | `if_match_required`, `stale_revision`, `upstream_not_found`, `invalid_input`, remediation codes |
| PUT | `/admin/v1/upstreams/{id}/api-key` | Bearer + `If-Match` | PutApiKeyBody | UpstreamResponse | `if_match_required`, `stale_revision`, `not_api_key_upstream`, `invalid_input`, remediation codes |
| PUT | `/admin/v1/upstreams/{id}/google-credential` | Bearer + `If-Match` | PutGoogleCredentialBody | UpstreamResponse | `if_match_required`, `stale_revision`, `not_vertex_credential_upstream`, `invalid_input` |
| PUT | `/admin/v1/upstreams/{id}/oauth-credential` | Bearer + `If-Match` | PutOAuthCredentialBody | UpstreamResponse | `if_match_required`, `stale_revision`, `unexpected_oauth_tokens`, `invalid_oauth_tokens` |
| PUT | `/admin/v1/upstreams/{id}/destination` | Bearer + `If-Match` | `{"base_url":"…"}` or `{"clear_base_url":true}` | UpstreamResponse | `if_match_required`, `stale_revision`, `conflicting_base_url`, `invalid_input`, provider check errors |
| POST | `/admin/v1/upstreams/{id}/subscription-metadata/refresh` | Bearer | None | SubscriptionMetadataResponse | `not_oauth_upstream` (any kind other than Anthropic OAuth, including other subscriptions, or no stored credential), `stale_oauth_credential`, `metadata_refresh_timeout`, `oauth_refresh_failed` |
| DELETE | `/admin/v1/upstreams/{id}` | Bearer + `If-Match` | None | None | `if_match_required`, `referenced_by`, `stale_revision` |
| POST | `/admin/v1/upstreams/preflight` | Bearer | PreflightRequest | PreflightResponse | `missing_api_key`, `invalid_input` |
| POST | `/admin/v1/upstreams/{id}/preflight` | Bearer | None | PreflightResponse | `not_api_key_upstream`, `upstream_not_found`, `api_key_credential_decrypt_failed` |
| GET | `/admin/v1/upstreams/{id}/workspaces` | Bearer | None | `{"workspaces":[{"id","name"}]}` | `not_api_key_upstream`, `non_anthropic_base_url`, `workspace_list_denied`, `probe_unreachable`, `api_key_credential_decrypt_failed` |
| GET | `/admin/v1/upstreams/{id}/usage?range=&step=` | Bearer | None | UpstreamKeyUsageResponse | `not_api_key_upstream`, `upstream_not_found`, invalid `range`/`step` |

#### Subscription limit resets

`GET /admin/v1/upstreams/limit-resets` returns fleet-wide cached reset snapshots, grouped by upstream and provider. `GET /admin/v1/upstreams/{id}/limit-resets` reads one snapshot. Neither route contacts the provider. Missing, stale, credential-mismatched, or pending-claim observations do not establish availability.

Overview shows coupon inventory in a small ticket-count column (`Ticket × N`) in the **Upstreams** table only when at least one visible upstream supports limit resets (`anthropic_oauth` or `openai_oauth`), and omits the `Coupons` column and fleet inventory polling completely in Gemini-only or API-key-only views; it never appears on principal rows. In mixed tables, only supported rows render a coupon button. Each supported upstream displays its own cached provider inventory; rows that share a provider account are not deduplicated into a combined count. The count describes active remaining coupons, not immediate usability or guaranteed model routing. Missing or stale inventory remains unknown rather than zero.

Opening a known positive count shows the coupon confirmation, even when the provider currently blocks use. Zero, unknown, failed or disconnected inventory opens History instead. History remains available while inventory loads. If coupons become available while you read History, select View coupons to inspect them; polling does not switch the view automatically. An unresolved reset opens its pending-result view first.

Anthropic grants retain the provider's label, raw `type`, `gives_back_weekly`, `unavailable_reason`, remaining count, expiry, eligibility, and exact `clears` scope. Window names normalize `five_hour` to `5h`, `seven_day` to `7d`, and `seven_day_*` to `7d_*`; other names remain unchanged. The observed `type: "full"` with `gives_back_weekly: true` is presented as a “Fable usage reset,” not “All weekly.” `7d_overage_included` maps 1:1 to `7d_fable` (`Weekly (Fable)`, matching the unified rate-limit header `anthropic-ratelimit-unified-7d_oi-*`), so coupons that include `7d_overage_included` in `clears` (such as weekly resets and Fable usage resets) display `Weekly (Fable)` as resetting to `0% used`, while preserving the exact provider key in Details (and including `Weekly (Fable portion)` in Details `Scope:` for Fable grants). Non-cleared model-scoped weekly windows (such as `7d_sonnet` and `7d_opus`) and `overage` remain `Unchanged`, and an unobserved `5h` window is omitted on Fable grants. While `Weekly (Fable)` resets deterministically to `0% used` and Fable resets return a positive Fable portion when `Weekly (Fable) > 0%`, shared `Weekly` shows the qualitative outcome `Fable portion restored` instead of projecting a numeric percentage.

The confirmation dialog shows each relevant allowance's current usage, expected effect, and next-refresh behavior for the selected coupon. Missing or stale usage remains unknown. Fable giveback is qualitative: the UI never subtracts independent quota percentages to predict the remaining weekly usage. Undocumented provider scope fields remain in Details. Expiry uses relative time with the exact timestamp available in a tooltip. The browser's local pending marker suppresses resubmission after a pending or uncertain claim; this is separate from the server's in-flight claim fence.

Anthropic guidance above Use considers the selected grant's current usage, natural resets, elapsed-period pace and expiry. For Fable grants, a fresh exhausted `Weekly` limit with positive `Weekly (Fable) > 0%` stays quiet unless the coupon expires on or before the natural reset; it still ranks behind direct full resets during initial grant selection. `Weekly = 100%` with `Weekly (Fable) = 0%` warns about `scope`. `Weekly < 100%` with `Weekly (Fable) = 0%` and no 5h usage yields `nothing_to_restore`. Sub-full positive Fable usage follows the standard `wait`, `save` (both weekly windows must satisfy the pace margin), and `expiry` rules and otherwise stays quiet. Only stale or missing runtime usage, reset, or expiry data produces an `unknown` warning. Guidance never disables Use or overrides provider restrictions.

OpenAI subscriptions expose banked reset-credit inventory and explicit credit consumption. These one-time resets are separate from usage-credit balances, automatic promotional resets, and paid instant-reset purchases. Preserve the provider's `available_count`, `applicable_available_count`, and each credit's `is_supported_by_plan` as distinct inventory and eligibility facts; the returned list may be capped. Unknown `reset_type` and status values remain provider values; titles and descriptions do not establish scope or eligibility. cc-lb does not offer a Gemini coupon claim without a verified provider contract.

The OpenAI confirmation dialog preserves `reset_type` and reports plan support as supported, not supported, or not reported. For `codex_rate_limits`, it describes the main Codex allowance; it does not map a credit title or support flag to specific plan windows. [OpenAI's reset guidance](https://help.openai.com/en/articles/20001498-how-resets-work-in-codex) explains full banked resets by plan: monthly for Go, five-hour and weekly for Plus and Business Standard, and weekly for Pro 100, Pro 200, and Pro 500. That guidance does not establish an individual credit's availability. A reset can change the affected allowance's next refresh time without changing the billing date; use refreshed usage instead of preserving the old countdown.

OpenAI decides whether to redeem a banked reset credit. cc-lb verifies the current account and the selected `codex_rate_limits` credit against live inventory. The credit must be available and explicitly supported by the plan. If it reports an expiry, that timestamp must be valid and in the future. cc-lb neither applies a usage threshold nor fetches usage as a precondition for consumption. Usage of 20% or less, or a missing or stale usage reading, does not block Use.

The optional `openai.manual_redemption` snapshot contains only `windows`. It reports observed main Codex allowances for display and expiry guidance, excluding additional model limits and usage-credit balances. Legacy `eligible` and `reason` fields are ignored. The confirmation shows a window with a fresh `0% used` reading as unchanged; the actual post-reset schedule comes from refreshed usage.

Coupon buttons highlight expiry risk within 24 hours or on or before a covered window's next natural reset. For OpenAI, the warning uses the earliest at-risk expiry among available, plan-supported Codex credits, regardless of usage percentage. The confirmation applies the same rule to the selected credit.

[Claude's reset guidance](https://support.claude.com/en/articles/17007452-what-is-a-limit-reset) and [Fable launch offer](https://support.claude.com/en/articles/17506494-claude-fable-5-2-launch-offers) explain that a Fable reset returns only the Fable portion of shared weekly consumption; usage spent on other models remains. It also refills the whole five-hour window when the account has one and clears `7d_overage_included` (`7d_fable`). Weekly limits keep their usual reset day and time. These documented effects do not reveal the account's numeric rebate on the shared `7d` window.

`POST /admin/v1/upstreams/{id}/limit-resets/claim` verifies the current provider account and submits the explicitly selected grant or credit with one provider POST. Authentication and authorization precede provider calls. A durable claim fence prevents overlapping redemption while the claim is in flight. Settlement advances the epoch after every outcome, including an unknown outcome, so older snapshots cannot become usable again. The fence remains pending only while work is in flight or settlement fails.

An HTTP `4xx` from OpenAI's credit consumption endpoint returns HTTP `422` with `error: "provider_rejected"`, numeric `provider_status`, and an optional safe `reason`. The dialog shows the reason when available and the provider's HTTP status otherwise. OpenAI's `nothing_to_reset` and `no_credit` result codes map to `not_limited` and `unavailable`, respectively, and may also include a safe `reason` in the claim result. The API never forwards the raw OpenAI response body. Anthropic claim responses are unchanged.

An uncertain claim, such as a timeout or lost reply after submission, returns HTTP `504` with `error: "claim_outcome_unknown"` rather than a definite rejection. Check the result before trying again. cc-lb never automatically resubmits a claim.

The response keeps the successful terminal `reset` or `already_used` result separate from `usage_refresh` and nullable `windows_reset`. An unknown reset-window count remains `null`, not zero. After either result, the handler awaits an immediate usage read, a fenced quota transaction, and publication to the serving replica's routing cache before returning `usage_refresh: "refreshed"`. For Anthropic OAuth upstreams, when `/api/oauth/usage` responds with HTTP `429`, cc-lb records `429` in `oauth_usage_poll_cursors` and falls back to a lightweight `/v1/messages` probe, publishing real `anthropic-ratelimit-unified-*` response headers under the same generation and reset-epoch fence only when at least one main quota window (`5h`, `7d`, `7d_fable`) is observed. `"failed"` preserves the reset result but reports that affected main quota freshness was not established, including when the refresh integration is unavailable or the fallback probe receives no main quota observations; it never triggers another redemption or replaces usage with optimistic zeroes. `"not_applicable"` means the upstream is no longer eligible for usage polling. Post-commit work retains the cancellation guarantee described in the [consistency contract](./consistency-contract.md#admin-mutations-and-audit-records).

For Anthropic and OpenAI polls, the quota transaction checks the captured OAuth generation and reset epoch before writing latest observations and checkpoints. Epoch settlement and quota publication serialize in storage, so a delayed pre-reset poll cannot commit stale quota after the reset. Cache publication then rejects older request sequences after a newer poll has published. Fenced observations are written directly rather than left in the asynchronous sample queue, and provider requests run outside cache synchronization. This guarantees the serving replica's publication boundary; peer replicas still converge asynchronously through their notification and hydration paths. No schema or migration is added.

OpenAI banked reset inventory is independent of routing-window support and ordinary usage credits. Monthly main usage can appear in the confirmation even though monthly routing quota is not represented. A monthly-only observation does not report `usage_refresh: "refreshed"`. Publishing inventory, ordinary usage credits, or an additional model allowance alone is insufficient; the reset result remains successful while `usage_refresh` reports `"failed"`.

Valid monthly observations remain normal successful scheduled polls and record a `200` attempt cursor. The scheduler's provider-success classification is separate from the post-reset refresh guarantee: without supported main quota publication, `usage_refresh` remains `"failed"`.

`GET /admin/v1/upstreams/{id}/limit-resets/history?limit=100` requires `upstreams:read_account`. It returns `{items, has_more, limit}` for recent claim attempts recorded by cc-lb, filtered by the exact claim action and upstream UUID route before the database limit. Upstream renames do not change that identity. The limit defaults to 100 and accepts 1–1000; `has_more` marks a bounded recent view, not a complete ledger.

Each item reports cc-lb's audit-write time as `recorded_at_unix_millis`, the normalized provider result, and any recorded provider type, weekly-return flag, request ID, cleared windows, reset-window count, and usage-refresh outcome. Actor attribution is only available on the audit route. Missing metadata stays `null`. Errors without a known provider result and older HTTP-success rows without a normalized result remain `unknown`; neither proves that a reset was used or unused. Inventory, grant dates, and disappeared credits do not establish reset history or provider redemption time.


#### UpstreamCreateBody

Create the upstream without a credential. `POST /admin/v1/upstreams` returns `201` with its ID and an `ETag`. Use that `ETag` as `If-Match` when installing the credential.

```json
{
  "name": "upstream-name",
  "kind": "anthropic_api_key"
}
```

For regional Vertex, specify `project_id` and `location`. `api_version` is `v1` or `v1beta1`. Use `express: true` only for the `vertex_api_key` Express target, which has no project or location. A `vertex_credential` upstream requires `vertex_credential_type`: `service_account`, `authorized_user`, or `impersonated_service_account`.

```json
{
  "name": "vertex-regional",
  "kind": "vertex_credential",
  "project_id": "my-project",
  "location": "us-central1",
  "api_version": "v1",
  "vertex_credential_type": "service_account"
}
```

A `global` upstream also serves models that only `us` or `eu` offers. For any other primary `location`, set `fallback_locations` to an ordered list such as `["us", "eu"]`.

#### Vertex fallback locations

Vertex offers different models in different locations. `fallback_locations` lists the locations cc-lb may use, in order, when the primary `location` does not serve the requested model. The list is empty by default. An upstream whose `location` is `global` then also uses `us` and `eu` for models that Google refuses in `global`, unless it has a custom `base_url`. It tries `us` first, or `eu` when only `eu` lists the model. Any other location stays the only one. A list that you set replaces this default. To keep requests in one area, set `location` to `us`, `eu` or a region instead of `global`. Google may process requests in any location you list, so include only locations that meet your data-residency requirements.

- List up to eight distinct locations, without the primary. Express targets and upstreams with a custom `base_url` do not accept a non-empty list. Clear the list before you set a custom `base_url`.
- cc-lb moves a request only when Google reports that the location does not serve the model: an HTTP `404` that names the model, or a Live close with code `1008` before `setupComplete`. Permission, quota, and server errors do not change the location. cc-lb remembers the refusal for a while, so later requests for that model skip the location.
- If no listed location serves the model, the client receives the error from the first location cc-lb tried.
- Creating explicit `cachedContents` and using them always happens in the primary location. Pick a primary that serves the models you use with this feature.
- A Live session resumed with a `sessionResumption` handle returns to the location that issued the handle. If you remove that location from the list, resuming returns `409 upstream_affinity_unavailable`.
- Cost estimates follow the location that served the request.
- With a `vertex_credential` upstream, `GET /gemini/v1beta/models` combines the model lists of all allowed locations. cc-lb drops a model from the list only when Google refuses its metadata, or both generation and Live, in every listed location that offers it. A model on the list can still be unavailable to your project.
- Preflight checks only the primary location. Changing the list keeps existing cached-content bindings; changing the primary invalidates them.

Upgrade every replica before you set `fallback_locations`.

#### Install or replace upstream credentials

Credential writers require a current `If-Match` and map to `upstream_credentials:update` in RBAC. The ordinary create, PUT, and PATCH endpoints reject credential and destination fields (`base_url`, `clear_base_url`) with `400 invalid_input`, even when their values are `null`.

- `PUT /admin/v1/upstreams/{id}/api-key`: send `{"api_key_value":"<PROVIDER_API_KEY>"}` for Anthropic, OpenAI, Gemini, xAI, Muse, or Vertex API-key upstreams. On Anthropic, also send `workspace_id` to use an org-scoped key in a `wrkspc_…` workspace. Use `clear_workspace_id: true` to remove the previous selection; do not send both fields. cc-lb sends the selection as `anthropic-workspace-id` on proxied requests. A key bound to one workspace rejects an explicit selection.
- `PUT /admin/v1/upstreams/{id}/google-credential`: send `google_credential` as a JSON string and `vertex_credential_type` matching the supplied credential. This route only accepts `vertex_credential` upstreams. It can change the stored type and credential in one write.
- `PUT /admin/v1/upstreams/{id}/wif-credential`: send `{"wif_config":...}` to bind or update workload identity federation (atomically replacing any stored secret, clearing stale `vertex.credential_type`, and syncing `vertex.quota_project_id` on Vertex upstreams). On `vertex_credential` upstreams, optional `vertex_project_id`, `vertex_location`, and `fallback_locations` update the target in the same write. Declare the server's workload identities first; see [Upstream workload identity](../site/src/content/docs/reference/configuration.md#upstream-workload-identity).
- `PUT /admin/v1/upstreams/{id}/oauth-credential`: send the [OAuth bundle import body](#cliapi-oauth-bundle-import) for an OpenAI, Gemini, xAI, or Muse OAuth upstream.

All four install routes accept optional `base_url` to set a custom destination or `clear_base_url: true` to switch to the provider default. Omit both to keep the current destination. cc-lb checks the proposed credential against the requested destination before committing both in one write. An OAuth import without a destination change retains its existing local bundle validation. The API-key, Google, and WIF writers accept `skip_preflight: true` to store a locally valid configuration without a provider check.

A successful write returns `200` with the updated upstream and a new `ETag`. A failed preflight leaves the previous credential and destination unchanged. An error after commit can still leave the change in place; see the [consistency contract](./consistency-contract.md#admin-mutations-and-audit-records). cc-lb encrypts credentials at rest and never returns them. Keep credential values out of shell history, logs, and source control.

#### Change the destination without replacing credentials

Send `PUT /admin/v1/upstreams/{id}/destination` with the current `ETag` in `If-Match` and either `{"base_url":"https://gateway.example.com"}` or `{"clear_base_url":true}`. This route maps to `upstream_credentials:update`. It returns the updated upstream and `ETag`; a changed destination advances `spec_revision`. Sending a URL and the clear flag together returns `400 conflicting_base_url`. Use an absolute HTTP or HTTPS URL without userinfo. Vertex uses only the override's origin (scheme, host, and port).

For an upstream with a credential, cc-lb preflights a changed destination with the stored credential against that destination. There is no skip flag on this route. For Anthropic, OpenAI, Gemini, xAI, and Muse API keys, a failed destination check is recorded in `api_key_access` without preventing the destination change. Vertex and OAuth checks must pass before the change is saved. OAuth uses the current access token and never refreshes it during the check. An empty upstream has nothing to probe. The audit records the old and new custom origins, not the credential.

#### UpstreamUpdateBody

```json
{
  "workspace_id": "wrkspc_...",
  "enabled": true
}
```

Every field is optional, and `PUT`/`PATCH` require `If-Match`. A missing or `null` `workspace_id` keeps the stored value, and `clear_workspace_id: true` removes it. Sending a non-null workspace and the clear flag together returns `400 invalid_input` with `field: "workspace_id"`. On an OpenAI WIF upstream, `clear_project_id: true` removes the project; a missing or `null` `project_id` keeps it. An unknown field returns `422 validation_failed` with the name in `field`, and nothing is changed.

On regional Vertex upstreams, a missing or `null` `fallback_locations` keeps the stored list, and an empty array clears it. Changing only this list does not recheck the credential.

Workspace, project, and Vertex location or API-version changes can recheck the stored credential against the already authorized destination. Set `skip_preflight: true` to skip that check, for example before a separate credential replacement that checks the new key. Successful create and update responses for an API-key upstream carry `Cache-Control: no-store`, like preflight.

#### UpstreamResponse

```json
{
  "id": "<UPSTREAM_ID>",
  "name": "upstream-name",
  "kind": "anthropic_api_key",
  "enabled": true,
  "warmup_enabled": false,
  "warmup_dialect_plugin": null,
  "spec_revision": 1,
  "key_hint": "sk-ant-api03-...wxyz",
  "api_key_access": {
    "verified": true,
    "checked_at_unix_secs": 1760000000,
    "key_class": "org_scoped",
    "inference": "ok",
    "workspace": { "mode": "selected", "id": "wrkspc_..." },
    "workspace_list": "ok",
    "usage_report": "ok",
    "key_type": null,
    "last_error": null
  },
  "status": {
    "last_apply_error": null,
    "last_apply_at_unix_secs": null,
    "last_warmup_at_unix_secs": null
  }
}
```

For Vertex responses, `vertex` is present for `vertex_api_key` and
`vertex_credential` upstreams:

```json
"vertex": {
  "project_id": "my-project",
  "location": "us-central1",
  "fallback_locations": ["us"],
  "api_version": "v1",
  "express": false,
  "credential_type": "service_account",
  "quota_project_id": null
}
```

The response object contains `project_id`, `location`, optional `api_version`,
`express`, `credential_type`, and `quota_project_id`. It omits both the
credential and the credential's principal identifiers. When present, the
`warmup_dialect_plugin` object exposes `wasm_registry_id`, optional
`wire_version`, and `config_set`, without the configuration body. Warmup
history reports the outcome without raw provider error detail.

`spec_revision` is the user-managed optimistic-lock counter used by `If-Match` and `ETag`. Background controller writes (status/lease/secret/token) never bump it. The nested `status` object holds system-managed operational state: only the apply daemon and warmup observer write here. `status.last_warmup_at_unix_secs` is the time any warm-up lane last succeeded. `warmup_enabled` defaults to `true` for `anthropic_oauth`, `openai_oauth`, and `gemini_oauth` upstreams created through `POST /admin/v1/upstreams` or the OAuth sign-in flow. For API-key upstreams, omitted or `false` remains disabled and explicit `true` is rejected; see [docs/upstream-warmup.md](./upstream-warmup.md).

When present, `key_hint` is a masked fragment, never the full key. For Anthropic, the hint can include the `sk-ant-<family>-` prefix and last four characters. `api_key_access` is the last stored capability snapshot; its `last_error` exposes only a remediation code. `verified` is `false` until a probe succeeds. For Anthropic, `key_class` is `workspace_bound`, `org_scoped`, or `unknown`. `workspace.mode` is `bound` when a check found the key works without a workspace header (`id` is set when Anthropic named the workspace), `selected` when cc-lb sends a chosen workspace `id`, and `required` with no `id` otherwise. `workspace_list` and `usage_report` are `ok`, `denied`, `error`, or `not_applicable`. `key_type` is `personal`, `service_account`, `workspace`, or `null` when Anthropic did not say.

#### API-key upstreams

cc-lb serves standard Console API keys: workspace keys (`sk-ant-api03-…`) and identity-linked personal or service-account keys (`sk-ant-usr-…`), which act in every workspace and need a `workspace_id`. Before any network call, it trims outer whitespace and rejects a key with inner spaces, line breaks, or non-ASCII characters, or one longer than 512 bytes, with `400 invalid_input` (`field: "api_key_value"`). It then rejects three key families locally, because they cannot call models:

| Prefix | Class | Code |
|---|---|---|
| `sk-ant-admin…` | Admin key | `key_admin` |
| `sk-ant-api01…` | Enterprise management key | `key_enterprise_scoped` |
| `sk-ant-oat01…` | OAuth access token; use an `anthropic_oauth` upstream instead | `key_oat` |

Other prefixes, including unknown ones, go to the probes. For a valid request, preflight always answers `200` with `Cache-Control: no-store`. An unknown field returns `422`, and no key is sent. The `verdict` is `ok`, `needs_workspace`, `rejected`, or `unreachable`. The response also carries `key_hint`, `classification`, `workspaces`, `capabilities`, `remediation[]`, and `checked_at`. The candidate route (`POST /admin/v1/upstreams/preflight`) stores nothing. The re-check route (`POST /admin/v1/upstreams/{id}/preflight`) probes the stored key and persists the new snapshot without bumping `spec_revision`. `GET /admin/v1/upstreams/preflight` returns `405`.

The inference probe sends `GET /v1/models`, then `POST /v1/messages/count_tokens`, to the same URLs proxied traffic uses: the scheme, host, and port of the configured `base_url`, with any path on `base_url` replaced by the request path. A `2xx` response that carries `anthropic-workspace-id` marks the key `workspace_bound`. A key whose account can act in several workspaces gets a `400` saying the request must include the `anthropic-workspace-id` header, so preflight reports `needs_workspace` with `workspace_required`. When a supplied workspace id is rejected by Anthropic (`400` "must be a valid workspace ID" or `404`), preflight reports `workspace_not_found`. A `2xx` with neither signal is classified `unknown` and accepted.

The org Admin API probes (workspace list, usage report, and per-key attribution) run only for an `org_scoped` key whose `base_url` is exactly `https://api.anthropic.com`: same scheme, host, and port, a root path, and no userinfo, query, or fragment. Any other host reports these capabilities as `not_applicable` with `non_anthropic_base_url`, and usage stays estimated. Probes never follow redirects, have bounded time and body size, and scrub the key from every stored or returned provider message.

Anthropic WIF upstreams on the default Anthropic origin use the scoped bearer token for Admin API reporting when the exchanged token grants `org:admin`. Reports cover the configured service account across workspaces, including traffic outside cc-lb. The wire attribution is `service_account`; `source` and list-price estimates follow the same rules as stored keys. Without `org:admin`, cc-lb uses local estimates and includes a `report_hint` explaining how to enable reporting. Other WIF providers continue to use local estimates.

The upstream response's optional `wif_principal` records the granted scopes, check time, and any service account, organization, and workspace metadata obtained from Anthropic. The service account and organization are returned only to callers with `upstreams:read_account`. Re-check refreshes this snapshot; the scheduler can also populate it for split admin deployments. Changing the federation binding or switching credentials clears the snapshot.

For WIF candidate checks, `POST /admin/v1/upstreams/wif/preflight` takes top-level `kind`, `wif_config`, optional `base_url` / `workspace_id`, and (when `kind` is `vertex_credential`) flat top-level Vertex target fields (`project_id`, `location`, optional `express`, optional `api_version`) with `deny_unknown_fields`. It verifies Stage 1 mint, Stage 2 exchange, and Stage 3 live provider probe, reporting each stage as `passed`, `failed`, `skipped`, or (for non-fatal 404 / inconclusive Vertex 400 probe status where Stages 1 and 2 succeeded) `unverified`.

The response's `remediation[].code`, the nested failure `error.code`, and `/usage` `fix.code` use one vocabulary:

| Code | Status | Meaning | Fix |
|---|---|---|---|
| `key_admin` | 400 | Admin key; it manages the org and can't call models | Use a standard Console API key |
| `key_enterprise_scoped` | 400 | Enterprise management key; no inference | Use a Console API key |
| `key_oat` | 400 | OAuth token; it expires and cc-lb cannot refresh it | Create an `anthropic_oauth` upstream |
| `key_invalid` | 400 | The configured endpoint answered `401` | Paste the key again or create a new one |
| `key_forbidden` | 400 | Valid key, but `count_tokens` answered `403` | Save it unverified with `skip_preflight` |
| `workspace_required` | 400 | The key acts in several workspaces | Send `workspace_id` |
| `workspace_not_found` | 400 | The key can't see that workspace | Check the id or the account's access |
| `workspace_id_malformed` | 400 | The id does not start with `wrkspc_` | Send a `wrkspc_…` id |
| `workspace_list_denied` | 403 | The key's account lacks the role to list workspaces | Copy the `wrkspc_…` id from Console |
| `non_anthropic_base_url` | 403 | `base_url` is not `https://api.anthropic.com`, so org probes do not run | Use the default endpoint for reported usage |
| `probe_unreachable` | 502 (504 on timeout) | The endpoint did not answer, or answered with something cc-lb can't classify: a `5xx`, a redirect (not followed), another `4xx`, or an oversized body | Try again, or save with `skip_preflight` |
| `key_workspace_scoped_usage_unavailable` | – | A bound key cannot read usage reports | Replace it with an All workspaces key |
| `role_insufficient` | – | The linked account's org role can't read usage reports | Raise the account's org role |
| `key_id_unresolved` | – | Usage can't be attributed to this key | Figures cover the whole workspace |
| `usage_never_checked` | – | Saved without a check, or created before checks existed | Re-check the key |
| `usage_poll_failed` | – | Usage reports stopped arriving | Fix the role or key; the poller retries |

Codes with a status are failure responses on key installation, applicable connection edits, and the workspace list. A rejected key installation can return a nested remediation body such as `{"error":{"code":"key_admin","message":"…"}}`. Re-check, the workspace list, and an update that rechecks the stored key return `500 {"error":"api_key_credential_decrypt_failed"}` if the credential cannot be decrypted. Replace it through `PUT /admin/v1/upstreams/{id}/api-key`.

`GET /admin/v1/upstreams/{id}/usage` reads storage only and makes no outbound call. It accepts the dashboard `range` (`15m`, `1h`, `6h`, `24h`, `7d`) and `step` (`minute`, `hour`) parameters. Anthropic's reports are hourly, so a `real` response to `step=minute` returns hourly buckets and echoes `"step":"hour"`; an `estimated` response keeps the requested step. `source` is `real` when the series comes from Anthropic's usage report and `estimated` when it comes from cc-lb's own request log. `attribution` is `api_key`, or `workspace` when Anthropic can't attribute usage to the key; `attribution_workspace_id` names the workspace a `workspace` attribution sums and is `null` otherwise. `stale` is `true` while the last report is kept after polling failed. `last_reported_unix_secs` is when the poller last received a usable report, independent of `range`, or `null` when no poll has succeeded. `totals.cost_usd_micros` is always an estimate at list price (`cost_is_estimate: true`), because Anthropic reports tokens per key, not cost. `fix` carries the single remediation code that explains a degraded mode, or `null`.

Reported usage comes from the `api_key_usage_poll` scheduler job, which polls each eligible upstream every 300 seconds by default; see [docs/scheduler.md](./scheduler.md#api-key-usage-polling).

`month` covers the current UTC calendar month. For stored keys, `billing_stop` describes the latest finished proxied request in that month. A later success or unrelated error clears this indicator. Anthropic uses `credits_exhausted` (400 credit balance), `spend_limit` (400 self-set usage limit), `tier_spend_cap` (429 tier monthly cap), or `billing_error` (402). OpenAI API-key upstreams use `openai_credit_balance_exhausted`, `openai_organization_spend_limit_exceeded`, `openai_project_spend_limit_exceeded`, or `openai_organization_usage_limit_exceeded` for documented 429 quota and spend-limit codes. Gemini API-key upstreams use `gemini_payment_required` for `payment_required` (402) and `gemini_failed_precondition` for `failed_precondition` (400). xAI API-key upstreams use `xai_spending_limit` (`403` with `code` `"spending-limit"` or `"personal-team-blocked:spending-limit"`) and `xai_zero_rpm` (`429` with a zero-RPM error message). Preflight also checks `x-ratelimit-limit-requests: 0`. Muse API-key upstreams use `muse_billing_error` for `402`.

For WIF, `month.billing_stop` reflects the saved routing exclusion, including while the upstream is disabled. It includes the provider reason when known, the observation time and optional `last_probe_at_unix_secs` and `next_probe_at_unix_secs`. Automatic checks pause while the upstream is disabled or needs credential repair. Additional reasons include `openai_api_key_spend_limit_exceeded`, `openai_insufficient_quota` and `gemini_billing_disabled`. An older stop without a recorded reason appears as `billing_error`.

On upgrade, cc-lb checks retained outcomes for each existing WIF upstream without a saved stop. A metered success can establish recovery only if it started after the refusal finished. An overlapping stream may finish successfully after credit runs out. A definite billing refusal restores the stop if the original upstream configuration is still at its first revision. Legacy requests do not identify the credential used. If the configuration was edited before the upgrade, the usage response can show `month.last_billing_rejection` as history without excluding the upstream. Recovery or a new billing target retires older evidence.

#### API-key routing after a provider rejection

Vertex AI can return `401 CREDENTIALS_MISSING` for both a missing header and a rejected API key. When Google explicitly rejects API-key authentication for `generateContent` or `streamGenerateContent`, cc-lb excludes that Vertex upstream. Check the key and target together. Replacing the key, completing a successful **Re-check**, or changing the endpoint, project, location or API version restores eligibility. A missing header or a `countTokens` rejection alone does not trigger this exclusion.

cc-lb excludes a key as soon as the provider explicitly rejects the credential or reports a billing stop. If the operation can safely move, the proxy tries another eligible upstream within the request's attempt limit. A malformed request keeps its original error. When an Anthropic credit-balance `400` exhausts the available choices, the client receives `429` with `Retry-After`. Later requests with no eligible upstream fail locally. A continuation tied to one account cannot move to a different owner.

Routing evaluates each attempt, including a failed attempt hidden by a successful fallback. For stored keys, the usage card describes the last finished request. For example, a generic Gemini `FAILED_PRECONDITION` can appear there without excluding a key. A rate limit, a model permission error, or missing usage data alone does not establish that the key has run out of credit.

Anthropic, OpenAI, Gemini and Vertex AI upstreams using workload identity federation (WIF) follow the same billing recovery schedule. Their usage cards show the active billing stop, including when a fallback succeeded. The worker obtains a short-lived credential for the affected upstream. Give the worker access to the same workload identity as the proxy.

If the token issuer explicitly rejects the configured grant type, client authorization for that grant, or requested scope, cc-lb suspends routing and automatic requests for that upstream. Correct the provider policy and run **Re-check**, or replace the WIF configuration. A generic `401`, `403`, expired assertion or missing reporting permission cannot establish that the entire upstream needs reconfiguration.

On a combined server, a stored WIF **Re-check** reports `wif_exchange_verified` separately from the provider preflight verdict. In a split deployment, `POST /admin/v1/upstreams/{id}/preflight` queues the saved credential for a worker. HTTP `202` returns `recheck_id` and `status: pending`. Read `wif_recheck` on `GET /admin/v1/upstreams/{id}?recheck_id={recheck_id}`. `ok` confirms the exchange. `rejected`, `unreachable` and `superseded` indicate a rejected check, an unavailable check or a changed configuration. A successful exchange lets the worker check billing again. Only a successful metered inference restores a billing-blocked upstream. Workers only receive checks for saved configurations.

- **Invalid key.** Replace the credential or run **Re-check** after restoring access. A verified authentication check can lift this exclusion. Workers never send scheduled inference requests to invalid or disabled keys.
- **Billing stop.** A worker checks the affected key after five minutes. If Anthropic reports a future reset time during the check, the worker waits for that reset. Otherwise, repeated billing rejections space checks about 30 minutes, two hours, then six hours apart, with jitter. A database lease lets one worker check each key. Run **Re-check** to bring the next check forward after a top-up. Deployments with separate proxy and worker processes need a running worker.
- **Muse.** Muse billing recovery uses only the model list and never sends inference. See [Muse errors, limits and recovery](#errors-limits-and-recovery). The next item does not apply to Muse.
- **Cost and recovery.** A successful model listing or token count cannot prove that a billable request will work. The worker sends a short synthetic prompt with a small output limit to the affected model. The provider may charge for this check. A successful inference with provider usage restores routing and stops the checks. It proves access to that model, which may include free-tier access, without establishing a particular cash balance. Timeouts and unrelated errors keep the key excluded.

The proxy strips any client-supplied `anthropic-workspace-id` header from every upstream request. API-key upstreams send their configured workspace instead.

### Principals API

| Method | Path | Auth | Request Body | Response Body | Error Codes |
|---|---|---|---|---|---|
| POST | `/admin/v1/principals` | Bearer | CreatePrincipalBody | PrincipalResponse | `conflict` |
| GET | `/admin/v1/principals` | Bearer | None | List of PrincipalResponse | None |
| GET | `/admin/v1/principals/{id}` | Bearer | None | PrincipalResponse | `unknown_principal` |
| PATCH | `/admin/v1/principals/{id}` | Bearer + `If-Match` | UpdatePrincipalBody | PrincipalResponse | `if_match_required`, `stale_revision` |
| DELETE | `/admin/v1/principals/{id}` | Bearer + `If-Match` | None | None | `if_match_required`, `stale_revision` |
| POST | `/admin/v1/principals/{id}/enable` | Bearer + `If-Match` | None | PrincipalResponse | `if_match_required`, `stale_revision` |
| POST | `/admin/v1/principals/{id}/disable` | Bearer + `If-Match` | None | PrincipalResponse | `if_match_required`, `stale_revision` |
| PUT | `/admin/v1/principals/{id}/allowed_models` | Bearer | AllowedModelsBody | PrincipalResponse | `stale_revision` |
| PUT | `/admin/v1/principals/{id}/cache-keepalive` | Bearer + `If-Match` | CacheKeepaliveBody | PrincipalResponse | `if_match_required`, `stale_revision` |

#### CreatePrincipalBody

```json
{
  "name": "principal-name",
  "kind": "machine",
  "allowed_models": ["claude-sonnet-4-5-20250929"],
  "default_limits": []
}
```

Unknown fields are rejected with `422`, here and in every other principal request. `PATCH` also accepts the body of a `GET` without `cache_keepalive`, but refuses a changed `id`, `kind`, or `enabled`.

#### CacheKeepaliveBody

Send this body to `PUT /admin/v1/principals/{id}/cache-keepalive` with the
current principal `ETag` in `If-Match`. The route requires `cache_keepalive:update`.
Principal create and PATCH reject the `cache_keepalive` field.

```json
{
  "cache_keepalive": {
    "enabled": true,
    "refresh_lead_time_5m_secs": 10,
    "refresh_lead_time_1h_secs": 300,
    "max_refreshes_per_session": 4,
    "max_total_duration_secs": 14400,
    "snapshot_max_bytes": 8388608,
    "min_cache_tokens": 10000,
    "classifier": {
      "extra_wait_for_user_tools": [],
      "treat_end_turn_as_ambiguous": false
    }
  }
}
```

The field is required. Send `{"cache_keepalive":null}` to clear the configuration,
or set `enabled: false` to disable keepalive while storing settings. An object
must include `enabled`. See the [keepalive runbook](./cache-keepalive-operator.md)
for defaults and provider eligibility.

For OpenAI Responses keep-alive with a selected `openai_api_key` upstream,
snapshots preserve client-supplied `OpenAI-Organization`, `OpenAI-Project`, and
`OpenAI-Processing-Region` selectors for renewals; absent selectors remain
absent. Credentials remain signer-owned and are never captured in snapshots.
OAuth behavior is unchanged. Historical snapshots lacking selector values need a
fresh eligible real request to capture them; an upgrade cannot recover values
that were not stored.

#### PrincipalResponse

```json
{
  "id": "<PRINCIPAL_ID>",
  "name": "principal-name",
  "kind": "machine",
  "enabled": true,
  "revision": 1,
  "allowed_models": ["claude-sonnet-4-5-20250929"],
  "default_limits": [],
  "cache_keepalive": null
}
```

`cache_keepalive` is the stored configuration, or `null` when unset.

By default, newly created principals (both manual admin creation and Federation
JIT provisioning) copy the configured template from
`default_principal_plugin_chains_v1` (seeded once by migration with the
built-in `subscription-preference` Router entry at order `0`). Use the
`default-chains` endpoints below to customize the template for future
principals without modifying existing ones, or use the per-principal
plugin-chain endpoints to add, remove, or reorder entries on an individual
principal.

#### Subscription preference

For [Gemini generation](#proxy-capability-boundary), this entry also prefers matching prefixes among API keys that survive the full chain. Removing it leaves the terminal strategy and session continuity in effect.

Anthropic, OpenAI, and Gemini OAuth candidates use the same tier order:
`KnownBase` > `PartialBase` > `Overage` > `UnknownProbe`. Within the winning
tier, cost-first selection uses quota pressure and reset pace as tiebreaks;
base-window warnings do not affect ranking.

OpenAI uses `5h` and `7d`; Pro accounts that report an absent `5h` window are
weekly-only. Gemini models (`gemini-*`) use `gemini_5h`/`gemini_7d`. Claude
(`claude-*`) and GPT-OSS (`gpt-oss-*`) models routed through Antigravity use
`third_party_5h`/`third_party_7d`. An unknown Gemini model family treats both
families as unknown rather than using either family's exhaustion or headroom.
Muse uses `muse_5h` and `muse_7d`, and only for requests from Muse Code.
Anthropic's shared and model-scoped window rules are unchanged.

Fresh utilization at or above `1.0`, rejection, or a disabled reason blocks
base quota. A stale hard negative remains blocking until its reported reset;
without a reset it remains blocking. Stale positive data is unknown.
Confirmed-absent windows are skipped; unobserved windows remain unknown.
API keys are retained only when no usable OAuth subscription remains. An
already-pinned sole candidate retains the existing preservation behavior.


### Plugins API

| Method | Path | Auth | Request Body | Response Body | Error Codes |
|---|---|---|---|---|---|
| GET | `/admin/v1/plugins/registry` | Bearer | None | RegistryListResponse | None |
| GET | `/admin/v1/plugins/registry/{id}` | Bearer | None | RegistryEntryResponse | `unknown_registry_entry` |
| GET | `/admin/v1/plugins/registry/{id}/references` | Bearer | None | RegistryReferencesResponse | `unknown_registry_entry` |
| PATCH | `/admin/v1/plugins/registry/{id}` | Bearer + `If-Match` | PatchRegistryBody | RegistryEntryResponse | `if_match_required`, `stale_revision`, `builtin_plugin_immutable` |
| DELETE | `/admin/v1/plugins/registry/{id}` | Bearer + `If-Match` | None | None | `referenced_by`, `stale_revision` |
| POST | `/admin/v1/plugins/registry/{id}/delete-with-references` | Bearer + `If-Match` + `X-Reference-Fingerprint` | None | RegistryCascadeDeleteResponse | `reference_fingerprint_required`, `references_changed`, `stale_revision` |
| GET | `/admin/v1/principals/{principal_id}/plugin-chain` | Bearer | None | ChainListResponse | None |
| POST | `/admin/v1/principals/{principal_id}/plugin-chain` | Bearer | InsertChainBody | PluginChainEntry | `conflict`, `unknown_registry_entry` |
| POST | `/admin/v1/principals/{principal_id}/plugin-chain/reorder` | Bearer | ReorderBody | None | `stale_revision` |
| GET | `/admin/v1/plugin-chain-entries/{id}` | Bearer | None | PluginChainEntry | `unknown_plugin_chain_entry` |
| DELETE | `/admin/v1/plugin-chain-entries/{id}` | Bearer | None | None | `stale_revision` |
| GET | `/admin/v1/plugins/default-chains?slot={slot}` | Bearer | None | DefaultChainListResponse | None |
| POST | `/admin/v1/plugins/default-chains` | Bearer | InsertDefaultChainBody | DefaultPrincipalPluginChainEntry | `duplicate_builtin_entry`, `router_chain_depth_exceeded`, `slot_singleton`, `unsupported_slot`, `unknown_registry_entry`, `conflict` |
| PUT | `/admin/v1/plugins/default-chains/shape` | Bearer | ReplaceDefaultShapeBody | DefaultShapeReplaceResponse | `missing_wasm_registry_id`, `invalid_replace_precondition`, `unsupported_slot`, `unknown_registry_entry`, `slot_singleton`, `storage_conflict`, `stale_revision` |
| POST | `/admin/v1/plugins/default-chains/reorder` | Bearer | ReorderBody | DefaultChainListResponse | `stale_revision` |
| GET | `/admin/v1/plugins/default-chain-entries/{id}` | Bearer | None | DefaultPrincipalPluginChainEntry | `unknown_default_plugin_chain_entry` |
| DELETE | `/admin/v1/plugins/default-chain-entries/{id}` | Bearer + `If-Match` | None | None | `stale_revision` |

`PatchRegistryBody` requires `label`; `null` clears it.

#### InsertChainBody

```json
{
  "slot": "router",
  "wasm_registry_id": "<PLUGIN_ID>",
  "config": {},
  "position": null
}
```

`RegistryEntryResponse` includes the inspected plugin metadata name, nullable `version`, SHA-256, supported slots, revision, and a live `refcount`. The `refcount` is computed from principal plugin-chain bindings, default principal plugin-chain templates, and upstream warmup dialect plugin bindings. When upgrading a plugin in place, removing a slot that a default template or a principal chain still uses fails with `409 wasm_upload_conflict`.

`POST /admin/v1/plugins/default-chains` returns `409 duplicate_builtin_entry` (with `existing_entry_id`) if `subscription-preference` is already bound in the Router template, `409 router_chain_depth_exceeded` (with `max_depth`) above 16 non-builtin Router entries, and `409 slot_singleton` (with `existing_entry_id`) when a singleton slot is already populated.

#### ReplaceDefaultShapeBody

Set the default Shape plugin when the slot is empty (`expected_entry_id` and `expected_revision` set to `null`, or both omitted):

```json
{
  "expected_entry_id": null,
  "expected_revision": null,
  "wasm_registry_id": "<PLUGIN_ID>",
  "config": {}
}
```

Replace the active Shape plugin when the slot is occupied:

```json
{
  "expected_entry_id": "<CURRENT_DEFAULT_SHAPE_ENTRY_ID>",
  "expected_revision": 0,
  "wasm_registry_id": "<PLUGIN_ID>",
  "config": {}
}
```

Clear the active Shape plugin by passing literal `null` for `wasm_registry_id`:

```json
{
  "expected_entry_id": "<CURRENT_DEFAULT_SHAPE_ENTRY_ID>",
  "expected_revision": 0,
  "wasm_registry_id": null
}
```

When replacing or clearing an occupied default Shape slot, supply both `expected_entry_id` and `expected_revision` from the active entry; when setting an empty slot, pass both as `null` or omit both fields. Providing only one of the two precondition fields returns `400 invalid_replace_precondition`. Precondition mismatches return:

- `409 slot_singleton` (with `existing_entry_id`) when the slot holds an entry whose `id` differs from `expected_entry_id` (including when `null` or omitted was sent while occupied).
- `409 storage_conflict` when `expected_entry_id` and `expected_revision` were provided, but the slot was already cleared by another write.
- `412 stale_revision` when `expected_entry_id` matches the active entry, but `expected_revision` is stale.

`PUT /admin/v1/plugins/default-chains/shape` requires an explicit `wasm_registry_id` field: pass a UUID to set or replace the singleton Shape template, or pass explicit `null` to clear it; omitting `wasm_registry_id` returns `400 missing_wasm_registry_id`.

`GET /admin/v1/plugins/registry/{id}/references` returns a `reference_fingerprint` and the current chain and warmup references. To remove the plugin and those references, send that value as `X-Reference-Fingerprint` and the plugin's current `ETag` as `If-Match` to `POST /admin/v1/plugins/registry/{id}/delete-with-references`. The route requires `plugin_chains:update` and rejects stale fingerprints with `409 references_changed`. Plain DELETE requires `plugins:delete` and rejects `?cascade=references` with `400 invalid_cascade`.

### Status and Export API

| Method | Path | Auth | Request Body | Response Body | Error Codes |
|---|---|---|---|---|---|
| GET | `/admin/v1/status` | Bearer | None | StatusResponse | `storage_unavailable` |
| GET | `/admin/v1/export` | Bearer | None | ExportResponse | `storage_unavailable` |

The proxy listener's `/readyz` returns `200` once the server has started, at least one principal is active, and at least one upstream is usable: enabled, applied, and, for OAuth, holding decryptable credentials that do not need a reconnect. Otherwise it returns `503` with `reason` set to `draining`, `startup_not_ready`, `no_ready_principal`, or `no_ready_upstream`. A broken OAuth upstream does not take a ready instance out of rotation: routing skips it, and `/readyz` stays `200` with `reason: "oauth_credentials_not_decryptable"` while any enabled OAuth upstream has credentials that cannot be decrypted. API-key preflight results, capability snapshots, and usage-poll failures are not part of readiness.

### CLI/API OAuth bundle import

Import tokens for `openai_oauth`, `gemini_oauth`, `xai_oauth`, and `muse_oauth` with
`PUT /admin/v1/upstreams/{id}/oauth-credential`. Use the upstream's `ETag`
in `If-Match`. The body accepts `oauth_tokens` (or its alias
`oauth_token_bundle`), an optional top-level `project_id` for Gemini only,
and optional `base_url` or `clear_base_url: true` to bind the destination to
the imported bundle. For a new upstream, first create it without a credential using
`POST /admin/v1/upstreams`. Do not send `name`, `kind`, or other upstream
settings in the credential PUT.

The `credential` command (alias `import`) reads the admin Bearer token from
`CC_LB_ADMIN_TOKEN`. To create an upstream, include `name`, `kind`, and the
credential fields in the input file, as in the examples below. Replace the
example token values and expiry timestamps with those from your provider.

```bash
# Supply CC_LB_ADMIN_TOKEN through a secret manager or process environment.
cc-lb admin --base-url "http://[::1]:9090" \
  upstreams credential --input ./openai-oauth.json
```

Without `--id`, the CLI creates the upstream before installing the bundle
with the returned revision. To replace credentials, pass
`--id <UPSTREAM_ID>` and `--revision <SPEC_REVISION>`. Include only
credential fields to leave settings unchanged. Leave out `kind`: the server
refuses it for an existing upstream, as it refuses any unknown field. The CLI
prints the error code and, if the server gives it, the field name. It does not
print the message, which can quote a value of the request. The CLI sends `base_url` or
`clear_base_url: true` with the credential, or to `/destination` if no
credential was supplied. It sends other settings in a separate upstream
write and enables OAuth warmup after credential installation when requested
on an existing upstream.

The create and install requests commit separately. If a later request fails
after an earlier write succeeded, the CLI reports the upstream ID. Read the
current state and revision before retrying with `--id` and `--revision`.

#### OpenAI OAuth

Create as `openai_oauth`. For the direct credential PUT using the default
destination, send only `oauth_tokens` from this CLI create file:

```json
{
  "name": "openai-cli",
  "kind": "openai_oauth",
  "oauth_tokens": {
    "access_token": "<ACCESS_TOKEN>",
    "refresh_token": "<REFRESH_TOKEN>",
    "expires_at_unix_secs": 1760000000,
    "account_id": "<OPTIONAL_ACCOUNT_ID>",
    "scopes": ["openid"],
    "never_refresh": false
  }
}
```

In refreshing mode (`never_refresh: false`), `access_token` and `refresh_token`
must be non-empty. The access-token expiry may already have passed; the
refresh-token expiry, when supplied, must still be in the future.
`account_id` is optional. When it is absent, cc-lb attempts to derive it from the
OpenAI account claim in the access-token JWT. OpenAI imports must not include
`project_id`.

OpenAI OAuth Responses traffic uses
`https://chatgpt.com/backend-api/codex` as its default base and appends
`/responses`: HTTPS for HTTP requests and WSS for WebSocket connections. A custom
base retains its path prefix before `/responses`. The downstream query is
preserved on the signed request. Other provider URL construction is unchanged.

For public `/v1/responses` requests on OpenAI OAuth upstreams, cc-lb defaults to omitting
`type: "message"` on `system` inputs. This also applies to WebSocket turns,
compaction and input-token counting. Each instruction keeps its role, content
and position, including after tool results.

Under **Settings → OpenAI API compatibility**, configure `system_message_type`,
`prompt_cache_options` and `prompt_cache_breakpoint` separately. Each defaults
to `drop`. Use `reject` to return a local 400 identifying the field, or
`passthrough` to let Codex validate it. A principal can override each server
default. Clearing the override restores inheritance. These policies leave
native Codex routes and API-key requests unchanged.

Codex rejects `prompt_cache_breakpoint` and `prompt_cache_options`. By default, when you
omit the options, send `{}`, or specify only `{"mode":"implicit"}`, cc-lb
omits the default options and block breakpoints without a custom policy.
It preserves breakpoints with a TTL or unknown fields for provider validation.
Codex chooses cache boundaries automatically. The `prompt_cache_key` stays
intact, but cache hits and cost can differ. Explicit mode and options with
a TTL or other fields pass through for the provider to accept or reject.
API-key requests keep their original cache controls.

#### Gemini OAuth

Use `kind: "gemini_oauth"` for both Gemini CLI enterprise grants and Gemini subscriptions. New subscription sign-ins and reconnects use the Antigravity OAuth client. The operator MUST configure both `[oauth.antigravity]` `client_id` and `client_secret`; cc-lb does not embed or default those credentials. If either key is absent, sign-in and refresh return `oauth_client_not_configured` with the missing configuration path. Google retired Gemini CLI consumer login on June 18, 2026; see the [transition announcement](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity/).

The existing Gemini CLI profile behavior is unchanged: enterprise grants retain `gemini_cli`, and a missing `oauth_profile` defaults to `gemini_cli`. Antigravity credentials retain `antigravity`, and cc-lb never refreshes a grant with the other profile's OAuth client.

```json
{
  "name": "gemini-subscription",
  "kind": "gemini_oauth",
  "project_id": "my-gemini-project",
  "oauth_tokens": {
    "access_token": "<ACCESS_TOKEN>",
    "refresh_token": "<REFRESH_TOKEN>",
    "expires_at_unix_secs": 1760000000,
    "oauth_profile": "antigravity",
    "scopes": ["openid"],
    "never_refresh": false
  }
}
```

The same refreshing-mode token and expiry rules apply. Supply a non-empty `project_id` at the top level or inside `oauth_tokens`; if both are present, they must match. Set `oauth_profile` to `gemini_cli` for an existing enterprise grant; omitting it uses that default.

For an interactive Gemini subscription sign-in, open the returned Google authorization URL in a browser. After approval, the browser lands on `http://localhost:51121/oauth-callback`; the page does not need to load. Copy the full URL from the address bar and paste it into the completion form. A bare authorization code also works. cc-lb validates the state token before exchanging the code.

Without an explicit upstream base override, Antigravity content requests use the configured Antigravity content origin, defaulting to `https://daily-cloudcode-pa.googleapis.com`. An explicit upstream base override takes precedence. For Antigravity generation requests, the signer qualifies bare tiered `/v1beta` model families on the wire from `generationConfig.thinkingConfig.thinkingLevel` (`low`, `medium`, `high`, `xhigh`), while routing and request events keep the downstream model and `thinking_level` separate. Usage polling calls `POST /v1internal:retrieveUserQuotaSummary` with `{"project":"<project-id>"}` and uses the same parser and fallback behavior as Gemini CLI sign-ins. Labeled `5h` and `weekly` summary buckets map to canonical windows: `gemini_5h` and `gemini_7d` for Gemini models, or `third_party_5h` and `third_party_7d` for Claude and GPT-OSS models.

`retrieveUserQuota` and unlabeled summary buckets retain period-unknown raw meters, exposed as `period_unknown_meters` on `GET /admin/v1/subscription-quotas/latest`. Polling keeps the provider's remaining fraction and reset time without inferring a `5h` or `7d` period from reset distance. A labeled bucket that reports exactly `remainingFraction: 1.0` and no `resetTime` is a window that has not started: it maps to its canonical window at 0% with no reset, and the admin web shows it as **Not started**. A labeled bucket with partial usage and no reset, or with a malformed reset, stays a raw meter. A listed bucket whose remaining fraction cannot be read is neither a reading nor proof of absence, so its window keeps its previous reading. Each poll makes at most one fallback fetch, preserves `429` throttling, and leaves prior observations intact when the fallback fails instead of writing false `Absent` records.

Gemini OAuth quota polls retain successful summary and fallback bodies in storage. `GET /admin/v1/subscription-quotas/latest` returns canonical windows and period-unknown meters; it never includes `raw_summary` or `raw_fallback`, regardless of the caller's role. Each stored body retains its own receipt time. If one request fails, the poll preserves that side's previous observation within the same binding and OAuth profile. Canonical windows and period-unknown meters carry the receipt time of the response that supplied them, so a slower poll cannot overwrite a newer reading with an older one.

OpenAI OAuth credit balances are retained as raw decimal strings in quota
observations. `GET /admin/v1/subscription-quotas/credit-history` returns
per-upstream and pool balance history for the requested relative range. Pool
membership matches the enabled OpenAI OAuth quota pool. Historical points hold
recorded balance state; only the current tail uses the balance sidecar's own
freshness. Missing, invalid, unlimited, stale, and partial balances remain
distinguishable. The pool sum is exact before clients truncate it for display.

> [!WARNING]
> Google Antigravity Additional Terms [§6](https://antigravity.google/terms) prohibit using third-party software, tools, or services to access the Service with Antigravity OAuth. The terms state that this is a breach and may be grounds for suspension or termination of Antigravity and/or Gemini CLI accounts. Operators decide at their own risk whether to use this integration.

#### Muse OAuth

Create as `muse_oauth`. Set `oauth_tokens` to a cc-lb bundle, or to the complete `auth.json` object that Muse Code writes under `$XDG_CONFIG_HOME/muse/`:

```json
{
  "oauth_tokens": {
    "schema_version": 1,
    "providers": {
      "meta": { "access_token": "<ACCESS_TOKEN>" }
    }
  }
}
```

A cc-lb bundle needs only `access_token`; `refresh_token` is optional. `expires_at_unix_secs` is optional and ignored because Meta does not report an expiry. cc-lb exchanges the token with Meta before it saves the credential.

The CLI accepts the raw `auth.json` when it replaces a credential:

```bash
cc-lb admin --base-url "http://[::1]:9090" \
  upstreams import --id <UPSTREAM_ID> --revision <SPEC_REVISION> --input ./auth.json
```

To create an upstream with the CLI, copy the file and add `name` and `"kind": "muse_oauth"` beside `providers`. The CLI ignores other top-level keys that Muse Code writes.

| Status and code | Meaning |
|---|---|
| `400 muse_api_key_upstream_required` | The file has only an API key. Create a `muse_api_key` upstream. |
| `400 credential_rejected` | Meta rejected the OAuth token. Sign in again. |
| `400 missing_account_identity` | Meta returned no account email. |
| `409 account_mismatch` | The token belongs to a different account from the stored credential. |
| `409 missing_existing_identity` | The stored credential has no known account email. |

Importing a credential does not make other clients eligible. The upstream still serves [Muse Code only](#muse-code-subscriptions).

#### Subscription account metadata

`GET /admin/v1/upstreams` returns `subscription_plan` on subscription rows
when the caller has `upstreams:read_account`. A `null` value means the plan
is unavailable. The same callers receive `account_email` when it is known.
The list reads stored data without contacting the provider.
Use the account detail endpoint for identity, organization and billing data.

`GET /admin/v1/upstreams/{id}/subscription-metadata` and OAuth status responses
include nullable `account_email`, `account_name`, `account_id`, `plan`,
`plan_name`, and `project_id` fields for OpenAI and Gemini subscriptions.
`plan` retains the provider's identifier; `plan_name` is a provider-supplied
display name when available.

For Anthropic OAuth, `POST /admin/v1/upstreams/{id}/subscription-metadata/refresh`
requires `upstreams:probe_stored` and uses the stored access token. If it has
expired or will expire within 60 seconds, the route returns
`409 stale_oauth_credential` without calling the provider or refreshing the
token. A short-lived token that cannot be refreshed earlier is still used until
its refresh is due. Reconnect the upstream if its credentials need replacement. The
metadata GET reads storage without contacting the provider.

OpenAI sign-in reads the account name and identity from display-only token
claims. Background usage polling updates the plan and email from the existing
Codex usage response only when its account ID matches the stored credential.
OpenAI organization memberships are not treated as ChatGPT workspace names.
Gemini sign-in reads the account name and email from Google userinfo and the
plan from `loadCodeAssist`, preferring the paid tier. The tier's name and ID
always come from the same tier. Background metadata collection fills older
records using the configured endpoints for the credential's OAuth profile.
Metadata failures preserve previously collected fields and do not invalidate
successful quota observations.
Project-only Gemini imports do not need an account email in the token bundle.
Their collected display identity is bound to the stored project and credential
generation. Replacing that credential invalidates the old identity until the
next successful collection. Background metadata writes atomically check both
the captured credential generation and the metadata read before collection,
so a delayed poll cannot overwrite account details saved by a newer reconnect.


The admin web uses the same plan labels in upstream lists, detail headers,
search, and OAuth account cards. Gemini's reported tier name takes precedence;
unknown plan identifiers remain readable. Claude Max 20x is shown as
[Claude Ultra](https://support.claude.com/en/articles/17728952-what-is-the-ultra-plan),
and Max 5x as
[Claude Max](https://support.claude.com/en/articles/11049741-what-is-the-max-plan).
Account identity appears in the detail header and remaining account facts,
while Connection contains the effective endpoint and the provider's Connect or
Reconnect action. Provider metadata collection adds no provider calls to the
proxy request path.

#### Access-only OAuth

For `openai_oauth`, `gemini_oauth`, or `xai_oauth`, set `never_refresh: true` to
import an access token without granting cc-lb refresh access. Use this
`oauth_tokens` object to install or replace the credential:

```json
{
  "access_token": "<ACCESS_TOKEN>",
  "refresh_token": "",
  "expires_at_unix_secs": 1760000000,
  "scopes": [],
  "never_refresh": true
}
```

`access_token` must be non-empty and `expires_at_unix_secs` is required.
Omit `refresh_token` or set it to the empty string, and omit
`refresh_token_expires_at_unix_secs` or set it to `null`. Any non-empty
refresh token, including whitespace, or any non-null refresh-token expiry is
rejected in access-only mode. Omitted `scopes` defaults to `[]`.
Gemini still requires the project id described above. OpenAI and xAI reject
`project_id`; OpenAI accepts an optional `account_id`.

For xAI, cc-lb infers `never_refresh: true` if `refresh_token` is omitted or
empty. For example, create an upstream with an access-only xAI bundle using
this CLI input file:

```json
{
  "name": "grok-subscription",
  "kind": "xai_oauth",
  "oauth_tokens": {
    "access_token": "<ACCESS_TOKEN>",
    "expires_at_unix_secs": 1760000000
  }
}
```

Updating `oauth_tokens` replaces the complete stored bundle atomically,
including `never_refresh`; it does not retain a previous refresh token.
Import does not require an access-token expiry in the future. Before each new
HTTP signing operation or upstream WebSocket handshake, cc-lb rejects an
access-only token whose expiry is at or before the current clock, before adding
provider authentication headers or wrapping a Gemini body. An already-open
provider WebSocket is not reauthenticated or closed merely because that token
expires. Proxy client-key authorization is a separate check.

`never_refresh` prevents token refresh calls across the direct, scheduled, and
bootstrap refresh paths. It does not disable generation, quota checks, or other
provider network operations. Replace an expired access token through this API
using a token supplied by its external owner. Do not copy or refresh a shared
OAuth grant. Existing refreshing credentials and Anthropic's long-lived
credentials, including their retained but unused refresh token, are unchanged.

On import, cc-lb encrypts the complete bundle. With a scheduler configured,
it seeds usage polling and any eligible warmup jobs; it skips the refresh job
for access-only credentials. The writer returns `200` with the updated
upstream, a new `ETag`, and `Cache-Control: no-store`. It returns no token
values. For Anthropic OAuth, use the interactive connect and reconnect flow below.

Treat the JSON input as a secret-bearing file. Prefer stdin or a temporary
file with mode `0600`, keep it out of shell history and source control, do not
log its contents, and remove or securely expire the file after the import.
Never place access or refresh tokens in the upstream name, query string, or
diagnostic output. The server does not return imported token values.

### Federation and client onboarding (`/federation`, `/connect`)

Admin Web `/federation` lists identity providers with their rules, sign-ins and signing keys, and adds a provider through a prompt for your coding agent (**Add provider**) or a form (**Add by hand**). `/connect` provides workstation setup prompts and manual steps for both **Federated sign-in** and **Proxy key** auth across Claude Code, Codex CLI, Gemini CLI, Muse Code, oh-my-pi, OpenCode, and SDK / `curl`.

The federation REST endpoints are mounted under `/admin/v1/federation`:

- `GET` / `POST /admin/v1/federation/issuers`, `GET` / `PATCH` / `DELETE /admin/v1/federation/issuers/{id}`
- `GET` / `PUT /admin/v1/federation/connect` (which issuers the Connect page starts with and leaves out)
- `GET /admin/v1/connect` (outside that prefix; what the Connect page needs, readable by every signed-in role: the public proxy URL, whether proxy keys are off, whether a principal exists, whether federation is on (`federation_enabled`), the default issuer, and the enabled, not hidden issuers with their enabled rules, without claims or target principals; no issuers or rules when `federation.enabled = false`)
- `GET` / `POST /admin/v1/federation/rules`, `GET` / `PATCH` / `DELETE /admin/v1/federation/rules/{id}`
- `GET /admin/v1/federation/identities`, `DELETE /admin/v1/federation/identities/{id}`
- `GET /admin/v1/federation/signing-keys`, `POST /admin/v1/federation/signing-keys/rotate`, `POST /admin/v1/federation/signing-keys/{kid}/retire`

All mutating federation routes use `If-Match` / `expected_revision` optimistic concurrency where specified, persist synchronous audit rows, and rebuild the serving replica's dynamic view (`add_dynamic_rebind_headers`), except `PUT /admin/v1/federation/connect`, which rebuilds nothing. Clients exchange IdP tokens at the unauthenticated `POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token` endpoints, or authenticate directly on proxy routes when an enabled issuer specifies an IAP `proxy_header`; see [Federated Proxy Authentication](./federation.md) and [Consistency Contract](./consistency-contract.md).

## OAuth Subscription Flow

The walkthrough below covers Anthropic PKCE. For Grok subscription sign-in, call `POST /admin/v1/oauth/draft/start` with `{"provider":"xai","flow":"device_code"}`. Open the returned `verification_url` and enter the `user_code` if prompted. Poll `POST /admin/v1/oauth/draft/complete` with the returned `state_token`, observing `poll_interval_secs` and `expires_at_unix_secs`. The completed draft creates an `xai_oauth` upstream through the normal draft-create endpoint. Reconnect through the upstream's `/oauth/start` and `/oauth/complete` endpoints. cc-lb saves rotated refresh tokens; terminal refresh failures require reconnecting.

For a Muse Code subscription, send `{"provider":"muse","flow":"device_code"}` to the same start endpoint and complete the draft the same way. cc-lb exchanges the approved OAuth token for a Muse Code key. It uses the OAuth token only for that exchange and the usage poll, and uses the key only for proxied requests. Meta's token response contains only `access_token` and `token_type`, so cc-lb shows the expiry as unknown and does not run a token refresh. Reconnect must use the same Meta account email. The resulting `muse_oauth` upstream serves [Muse Code only](#muse-code-subscriptions).

### Step-by-Step Walkthrough

1. Create an OAuth upstream:

```bash
curl -X POST http://[::1]:9090/admin/v1/upstreams \
  -H "Authorization: Bearer <TOKEN>" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "oauth-upstream",
    "kind": "anthropic_oauth"
  }'
```

2. Start the OAuth flow:

```bash
curl -X POST http://[::1]:9090/admin/v1/upstreams/<UPSTREAM_ID>/oauth/start \
  -H "Authorization: Bearer <TOKEN>" \
  -H "Content-Type: application/json" \
  -d '{}'
```

The request body is an empty object; `POST /admin/v1/oauth/draft/start` takes the same body. Every start requests a 365-day long-lived credential — there is no mode to choose. The response returns the authorization URL and state token:

```json
{
  "authorize_url": "https://provider.com/oauth/authorize?client_id=<CLIENT_ID>&state=<STATE_TOKEN>...",
  "state_token": "<STATE_TOKEN>"
}
```

3. The user visits the `authorize_url` in their browser, completes the authorization, and gets redirected to the redirect URI with a `code` query parameter.

4. Complete the OAuth flow:

```bash
curl -X POST http://[::1]:9090/admin/v1/upstreams/<UPSTREAM_ID>/oauth/complete \
  -H "Authorization: Bearer <TOKEN>" \
  -H "Content-Type: application/json" \
  -d '{
    "state_token": "<STATE_TOKEN>",
    "code": "authorization-code"
  }'
```

Response:

```json
{
  "upstream_id": "<UPSTREAM_ID>",
  "expires_at_unix_secs": 1716934800,
  "access_token_fingerprint": "a1b2c3d4",
  "mode": "long_lived_365d",
  "long_lived_fallback": false,
  "fallback_reason": null,
  "granted_expires_in_secs": 31536000
}
```

`mode` reports the credential mode actually negotiated. `long_lived_fallback` is `true` when the long-lived request did not produce a long-lived credential and cc-lb stored a normal refreshing credential instead; `fallback_reason` reports why: `"rejected"` when the provider returned `400 invalid_request` for the custom expiry and cc-lb transparently retried the same authorization code without it, `"clamped"` when the provider accepted the exchange but granted a materially shorter lifetime than requested, or `"scope_rejected"` when the provider rejected the year-long grant because the operator configured a scope outside the inference-only set (`user:profile` and `user:inference`). `granted_expires_in_secs` reports the access-token lifetime the token endpoint actually granted. `POST /admin/v1/oauth/draft/complete` returns the same fields.
### Credential Modes

Every Anthropic OAuth connect requests a 365-day long-lived access token; there is no mode setting. cc-lb resolves the outcome itself and stores the credential in one of two modes:

- **`long_lived_365d`**: a long-lived access token that is never refreshed. The operator reauthorizes roughly once a year instead of roughly every 30 days. Quota polling, warm-up bootstrap and watchdog work, automatic subscription-metadata refresh, and authentication-failure reporting remain enabled exactly as for a refreshing credential.
- **`refreshing`**: the classic 8-hour access token kept alive by the background and lazy refresh paths described below. cc-lb stores this mode when the token endpoint refuses the year-long `expires_in`, accepts it but grants a lifetime that does not outlive the 30-day refresh-token window, or the configured scopes prevent a year-long grant.

The default `oauth.anthropic.scopes` is `["user:profile", "user:inference"]`. Anthropic only grants year-long access tokens for inference-only scopes. Operators who explicitly configure `org:create_api_key` keep that setting, but their connections fall back to `refreshing` mode, and cc-lb reports that reason. Other explicitly configured scopes can likewise prevent a year-long grant.

cc-lb always stores the access-token lifetime the token endpoint actually returned; the requested 365 days is never assumed or substituted. If Anthropic accepts the exchange but grants a materially shorter lifetime than requested — at or below the 30-day `LONG_LIVED_MIN_GRANT_SECS` threshold — cc-lb treats that as a refusal of the long-lived grant and keeps the credential in `refreshing` mode, so the stored refresh token remains the renewal path and the upstream cannot silently expire with no way to renew. The threshold exists because Anthropic anchors refresh tokens to a 30-day window: a grant that does not outlive that window buys nothing over the refreshing flow while giving up the ability to renew. A grant longer than 30 days but shorter than the request remains long-lived and is stored with the lifetime actually granted.

Long-lived credentials still store the refresh token returned with the grant, but cc-lb never uses it: redeeming it would make Anthropic revoke the 365-day access token and hand back a short-lived one. When Anthropic rejects a long-lived credential with `401`, on a proxied request or the periodic usage poll, cc-lb records the reconnect-required state, routing stops selecting the upstream, and the dashboard surfaces a reconnect prompt; cc-lb does not attempt a rotation as a recovery path. Re-running the connect/reconnect flow requests a long-lived credential again, so an upstream returns to `refreshing` mode only when the provider refuses, clamps, or cannot grant the requested scopes.
### Refresh Semantics

cc-lb schedules a refresh 300 seconds before each access token expires. If the provider issues a token for less than 600 seconds, cc-lb refreshes it after half that lifetime, but at least 30 seconds after the previous exchange. A watchdog recreates missing refresh jobs (every 9360 seconds by default). A 90-second database lease, renewed while a refresh runs, keeps replicas from using the same refresh token at once.

If the token is expired or within 30 seconds of expiry when a request is signed, the request starts or joins a refresh and continues with the new token.

If a refresh fails temporarily, requests do not wait for the next attempt. They use another eligible upstream, or return `502` if there is none. cc-lb tries again:

- about 90 seconds after a `408`, a `5xx`, a timeout or a lost connection, because the provider may already have replaced the refresh token, or when another process held the refresh
- 30 seconds after any other `4xx` that does not require reconnecting, or when no connection could be made

With a single upstream, requests can therefore return `502` for that long after the token endpoint recovers, and longer if the refresh job itself keeps failing. After six failed attempts the job ends, and the next request or usage poll for that upstream tries again.

A terminal refresh result (`400 invalid_grant`, `401`, or a known expired refresh token), as well as an HTTP `401` that persists after a forced refresh succeeds on a live request or usage poll, records a reconnect-required state that scheduled, watchdog, and lazy refresh paths honor until the credential is replaced or the account is reconnected. Routing also stops selecting a reconnect-required OAuth upstream; the periodic reconciler picks up the state change on the next successful reconcile or rebuild on every replica. Other `400` responses, network failures, and `5xx` responses remain transient and retry.

Both refresh paths are disabled end to end for `long_lived_365d` credentials: cc-lb never schedules a refresh for them and the signer never attempts a lazy refresh.

## Wasm Upload Workflow

You upload Wasm plugins via a multipart POST request to `/admin/v1/plugins/wasm`.

### Upload Process

1. Send a multipart request containing the Wasm binary:

```bash
curl -X POST http://[::1]:9090/admin/v1/plugins/wasm \
  -H "Authorization: Bearer <TOKEN>" \
  -F "original_filename=plugin.wasm" \
  -F "bytes=@path/to/plugin.wasm"
```

Supported slots are derived from the hooks the Wasm exports, and the registry name comes from the plugin metadata embedded in the Wasm. `original_filename` is optional and defaults to `<metadata-name>.wasm`.

Response:

```json
{
  "sha256_hex": "sha256-hex-string",
  "id": "<PLUGIN_ID>",
  "size_bytes": 1024,
  "original_filename": "plugin.wasm",
  "version": "1.0.0",
  "revision": 1,
  "idempotent": false,
  "action": "created"
}
```

Upload actions are:

- `created`: new plugin metadata name.
- `noop`: same metadata name and same SHA-256; returns `200` and preserves the registry row.
- `replaced`: same metadata name and different SHA-256; preserves the registry `id`, updates the version/SHA/metadata, and triggers dynamic rebind.

Higher semantic versions replace in place without a confirmation round trip. Same, lower, missing, or unparseable replacement versions require a `409 replacement_confirmation_required` response first:

```json
{
  "error": "replacement_confirmation_required",
  "name": "my-plugin",
  "replace_registry_id": "<PLUGIN_ID>",
  "expected_revision": 3,
  "current_version": "1.0.0",
  "incoming_version": "1.0.0",
  "current_sha256_hex": "...",
  "incoming_sha256_hex": "..."
}
```

Retry the same upload with `confirm_replacement=true`, `replace_registry_id`, and `expected_revision` to approve the replacement.

A replacement must keep every slot in which the plugin is attached; otherwise the upload returns `409 wasm_upload_conflict` and changes nothing. If the plugin changed since the confirmation, it returns `409 replacement_confirmation_mismatch`.

### Validation and Deduplication

- **Size Limit**: The upload is limited to 32 MiB per blob.
- **Magic Bytes**: The server performs a magic-bytes check to verify that the uploaded file starts with `\0asm`.
- **Wasmtime Validation**: The server inspects the plugin with wasmtime (`inspect_wasm`) to verify required exports (`cc_lb_alloc`, `cc_lb_free`, `memory`, and the per-slot hook), reject disallowed host imports, and confirm the embedded BLAKE3 schema hash matches the slot's wire contract.
- **SHA-256 Deduplication**: The server computes the SHA-256 hash of the bytes to deduplicate uploads. Same-name/same-SHA uploads are noops; same-name/different-SHA uploads follow the semantic-version replacement policy above.
- **Reference Counting**: The server computes plugin references from principal plugin-chain rows and upstream warmup dialect plugin rows. A normal delete of a referenced registry entry is blocked with `referenced_by`; an intentional cascade delete requires the latest reference fingerprint and removes all listed references atomically.

## Upgrading

Migrations run at startup and cannot be reversed. An older version does not start on an upgraded database, and one still running may not work correctly. When a release adds migrations:

1. Stop every replica: proxy, admin and worker.
2. Back up the database. For SQLite, copy the storage and scheduler files, with any `-wal` files beside them. Keep the configuration file, or your Helm values, with the backup.
3. Remove settings that the new version no longer accepts; the CHANGELOG lists them under **Breaking**. `cc-lb config validate --config <file>` with the new version names them.
4. Start the new version and wait until it is healthy. On a large database, migrations can take minutes; with Helm, raise `probes.startup.failureThreshold` first.

With Helm:

```sh
kubectl scale deployment -l app.kubernetes.io/instance=<release> --replicas=0
kubectl wait --for=delete pod -l app.kubernetes.io/instance=<release> --timeout=120s
# Back up the database, then:
helm upgrade <release> <chart> -f values.yaml
# Only with autoscaling, which does not start from zero:
kubectl scale deployment -l app.kubernetes.io/instance=<release> --replicas=<minReplicas>
```

Do not switch `updateStrategy.type` to `Recreate` for this: the upgrade can fail on releases installed with Helm 4. If a GitOps controller manages the release, pause it first so that it does not scale the Deployment back up.

To go back, stop every replica, restore the backup, and start the old version with the old configuration file.

## Multi-Replica Operations

In multi-replica deployments, replicas coordinate configuration updates and background tasks.

### Coordination Mechanisms

- **LISTEN/NOTIFY**: Replicas subscribe to Postgres `LISTEN/NOTIFY` channels to receive real-time change events. When a replica receives a notification, it rebuilds its local `DynamicView` snapshot within sub-seconds.
- **Reconciliation Fallback**: If a replica misses a notification, a background reconciler polls the database every 60 seconds as a fallback.
- **Database Lease**: For background tasks like OAuth token refresh, replicas use a database-backed UUID lease to ensure only one replica performs the refresh.
- **Status Monitoring**: You can monitor the status of all replicas and check for partial-failure states via the `/admin/v1/status` endpoint.
- **Storage Backend**: Use Postgres for multi-replica deployments.

## Editing startup configuration

`GET /admin/v1/config/editor` and `PUT /admin/v1/config/draft` use the marker
`__CC_LB_STORAGE_URL_UNCHANGED__` instead of non-empty values for
`oauth.antigravity.client_secret`. The editor keeps empty secrets empty. The
marker also hides `storage.url` and `storage.pool.listener_url`.

Validation, download, and save resolve the marker from the current file.
`GET /admin/v1/config/history` lists revision numbers, timestamps, and `has_config`.
`GET /admin/v1/config/history/{revision}` returns that saved file with the same
marker in place of secrets, which are never stored in the history. It answers
404 `config_version_not_found` for an unknown revision and 409
`config_version_not_stored` for a version saved before contents were kept.
A URL with user info, a query, or a fragment may carry a credential, so the
history holds `__CC_LB_HIDDEN_URL__` in its place, or in place of any text that
contains one. This marker does not mean "unchanged": validation, download, and
save refuse a draft that still has it. A credential in the path of a URL is not
recognized. The editor and drafts show such URLs in full.
To change the Antigravity client secret, send
`antigravity_client_secret_replacement` with `POST /admin/v1/config/draft/validate`,
then with `POST /admin/v1/config/draft/download` or `POST /admin/v1/config/save`.
The replacement takes precedence over the file value and is never stored in the draft. Download requires `config:export` and returns TOML with
secrets restored. Handle the file as a credential. The editor cannot publish
changes to settings that belong to the deployment: `admin.auth`, `upstream_wif`,
`listener.admin_addr`, `storage.kind`, `storage.path`, `storage.url`, and
`storage.pool.listener_url`. Save answers 409 `deployment_owned_config` and names
the setting in `field`. Change it in the deployment configuration and restart.

## Configuration Restarts and TLS Reloads

Every change to `cc-lb.toml` requires a process restart. cc-lb does not hot-reload the configuration file or any individual field.

`SIGHUP` reloads only the contents of the TLS certificate and key files at the paths already configured by `listener.tls.cert_path` and `listener.tls.key_path`. Keep both paths unchanged. Changing either path, or changing any other `cc-lb.toml` setting, requires a process restart.

Upstreams, principals, and plugin chains remain dynamic because they are stored in the database rather than `cc-lb.toml`.

## Audit and Redaction Guarantees

The system enforces strict audit and redaction guarantees to prevent sensitive credentials from leaking into logs or audit trails.

### Guarantees

- **Typed Audit Payload**: All administrative actions are logged using a typed `AuditPayload` enum, which ensures that only non-sensitive metadata is captured.
- **CI Grep Lint**: The codebase is protected by a CI grep lint that blocks any commit containing token literals or unredacted credentials.
- **AEAD Encryption**: Sensitive fields, such as OAuth tokens and API keys, are encrypted at rest using AEAD (Authenticated Encryption with Associated Data).
- **Associated Authenticated Data**: The system binds the encryption to the specific resource by using the upstream UUID as the Associated Authenticated Data (`aad = upstream_id.as_bytes()`). This prevents credentials from being copied or associated with a different upstream.

## Troubleshooting

This section lists common failures and their diagnosis steps.

### Server exits with "storage is required"

- **Symptom**: The server fails to start and logs "storage is required".
- **Diagnosis**: There is currently no Postgres-as-startup-storage path.
- **Workaround**: Use the sqlite backend for single-replica deployments until a follow-up implements Postgres startup storage.

### OAuth refresh fails persistently

- **Symptom**: OAuth tokens are not refreshed, and requests fail with expired token errors.
- **Diagnosis**: Check the `/metrics` endpoint for `cclb_oauth_refresh_total{outcome="..."}` to see the error categorization.
- **Workaround**: Verify that the network can reach the OAuth provider and that the client credentials in `cc-lb.toml` are correct. Transient network, `5xx`, and non-terminal `400` refresh failures retry. For `400 invalid_grant`, `401`, or a known expired refresh token (including an HTTP `401` that persists after a forced refresh succeeds on a live request or usage poll), rerun connect/reconnect to replace the credential; scheduled, watchdog, and lazy refresh paths do not retry while reconnect is required.

### Long-lived OAuth credential returns 401

- **Symptom**: An OAuth upstream stops receiving requests (they fail over to another upstream, or fail with expired token errors when no other upstream is usable), and no refresh is attempted.
- **Diagnosis**: Check `GET /admin/v1/upstreams/{id}/oauth/status`; the response includes `status`, `has_credentials`, `mode`, `refresh_token_present`, and `can_refresh`. A `long_lived_365d` credential reports `can_refresh: false`. A 401 on a long-lived credential is terminal — cc-lb never rotates it and records the upstream as reconnect-required until it is reauthorized.
- **Workaround**: Re-run the connect/reconnect flow to reauthorize. Storing the new credential clears the reconnect-required state, and routing resumes on the next successful reconcile or rebuild. The flow requests a long-lived credential again; the upstream ends up in `refreshing` mode only when the provider refuses or clamps the grant.

### Upstream reports `refreshing` instead of a long-lived credential

- **Symptom**: An OAuth upstream was connected expecting a `long_lived_365d` credential, but `GET /admin/v1/upstreams/{id}/oauth/status` and the completion response report `mode: "refreshing"`.
- **Diagnosis**: Anthropic accepted the exchange but granted a materially shorter lifetime than the requested 365 days — at or below the 30-day threshold — so cc-lb treated the grant as a refusal of long-lived mode and kept the credential refreshable. The completion response reports this as `long_lived_fallback: true` with `fallback_reason: "clamped"`, and a clamp is logged with a warning. This is the safe outcome: the stored refresh token remains the renewal path, so the upstream cannot silently expire with no way to renew. An outright `400 invalid_request` rejection produces the same `refreshing` result with `fallback_reason: "rejected"`.
- **Workaround**: None required — the credential renews normally. To attempt long-lived mode again, re-run the connect/reconnect flow; if Anthropic still clamps the grant, the provider does not currently honour the custom expiry for this account.

### Replica B doesn't see new upstream after 5s

- **Symptom**: Changes made on Replica A are not visible on Replica B within a few seconds.
- **Diagnosis**: This indicates a cross-replica visibility lag. Postgres `NOTIFY` should provide sub-second updates. If `NOTIFY` is blocked or misconfigured, the 60-second reconciliation fallback will eventually sync the state.
- **Workaround**: Check the database connection and verify that the database user has correct permissions for `LISTEN` and `NOTIFY` operations.

### Plugin upload returns 413

- **Symptom**: Uploading a Wasm plugin fails with a 413 Payload Too Large error.
- **Diagnosis**: The uploaded Wasm file exceeds the 32 MiB limit.
- **Workaround**: Optimize the Wasm binary size or split the plugin logic if possible. Ensure that the file size is strictly under 32 MiB.

### Vertex AI Gemini

The two supported Vertex kinds are `vertex_api_key` (Express or regional project-bound key) and `vertex_credential` (regional service-account, authorized-user, or impersonated-service-account JSON). Vertex preserves Gemini-shaped ingress. Express and regional API-key targets support generate, stream, and countTokens only: Google rejects API keys for cached-content creation, the publisher model catalog, and Live. Regional credential targets additionally support approved cached-content create/use, publisher model-catalog list/get, and Live WebSocket routes through Vertex. The catalog is a minimal publisher projection, not entitlement-aware; project access still controls whether a listed model works. Explicit cached-content billing remains Vertex-controlled, and cc-lb does not promise cache discounts or expose billing receipts. Use least-privilege service accounts. Bedrock, AWS SigV4, ambient ADC/metadata-server credentials, and external-account files remain unsupported. Vertex is excluded from subscription quota, warmup, and keepalive. Upgrade every replica before creating Vertex rows. To go back to a version without Vertex support, restore the backup from before the upgrade, as described in [Upgrading](#upgrading). An older version does not start on an upgraded database, even after the Vertex rows are deleted. See [`vertex-ai-qa.md`](vertex-ai-qa.md).

Creating or updating a Vertex upstream runs a preflight that sends one free `countTokens` request with the stored key or a freshly minted token. It proves authentication, project access, and API enablement. It sends no billed generation request, so a billing problem can pass preflight and surface on the first generation request. Service-account JSON may carry its private key as PKCS#8 (`BEGIN PRIVATE KEY`, the form Google issues) or PKCS#1 (`BEGIN RSA PRIVATE KEY`).
