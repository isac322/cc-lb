---
title: Configuration
description: Configure secrets, admin authentication, storage, proxy listeners, and scheduler behavior.
slug: docs/reference/configuration
---

cc-lb reads configuration from `cc-lb.toml` and environment-backed secret references. Keep secret values in the environment or deployment secret store.

## Required startup inputs

- `CC_LB_MASTER_KEY` for encrypted runtime fields. Generate it once and reuse it; a new key cannot read stored credentials.
- An admin authentication provider and its secret, such as `CC_LB_ADMIN_TOKEN`.
- A storage URL or path supported by the selected server build.
- A proxy and admin listener configuration.

## Admin provider

```toml
[[admin.auth.providers]]
kind = "static_token"
id = "local"
token_env = "CC_LB_ADMIN_TOKEN"
```

## Proxy keys

Static proxy keys (`sk-cclb-...`) are enabled by default (`disabled = false`). To require federated authentication and block both existing static proxy-key traffic and new proxy-key issuance without revoking existing keys:

```toml
[proxy_keys]
disabled = true
```

Or via environment variable: `CC_LB_PROXY_KEYS__DISABLED=true`. When set back to `false`, previously issued unrevoked keys resume working immediately.


## Public proxy address

`listener.public_proxy_url`, or the environment variable `CC_LB_LISTENER__PUBLIC_PROXY_URL`, is the base URL clients use to reach the proxy listener, for example `https://proxy.example.com`. The admin web puts it in client setups. When it is unset, the admin web asks for the address.

```toml
[listener]
public_proxy_url = "https://proxy.example.com"
```

## Subscription OAuth providers

The optional `[oauth.anthropic]`, `[oauth.openai]`, and `[oauth.gemini]` sections override provider endpoints and installed-app client settings for authenticated subscription login. Defaults target the real provider endpoints; use local mock URLs only for tests or isolated development. Muse Code sign-in uses fixed Meta endpoints and has no `[oauth.muse]` section.

```toml
[oauth.openai]
client_id = "app_EMoamEEZ73f0CkXaXp7hrann"
authorize_url = "https://auth.openai.com/oauth/authorize"
token_url = "https://auth.openai.com/oauth/token"
browser_redirect_uri = "http://localhost:1455/auth/callback"
device_usercode_url = "https://auth.openai.com/api/accounts/deviceauth/usercode"
device_token_url = "https://auth.openai.com/api/accounts/deviceauth/token"
device_verification_url = "https://auth.openai.com/codex/device"
device_redirect_uri = "https://auth.openai.com/deviceauth/callback"

[oauth.gemini]
code_assist_url = "https://cloudcode-pa.googleapis.com/v1internal"
userinfo_url = "https://www.googleapis.com/oauth2/v3/userinfo"

[oauth.antigravity]
client_id = "<ANTIGRAVITY_CLIENT_ID>"
client_secret = "<ANTIGRAVITY_CLIENT_SECRET>"
```

`device_usercode_url`, `device_token_url`, `device_verification_url`, and `device_redirect_uri` serve the device-code flow (requesting a user code, polling for device authorization to obtain an authorization code and PKCE verifier, directing the operator to the verification page, and providing the device callback URI). The browser flow starts at `authorize_url` and uses `browser_redirect_uri` so the operator can paste the localhost callback address from a remote browser. Both flows exchange the authorization code for tokens at `token_url`.

### Gemini OAuth profiles

Gemini OAuth credentials retain the profile that issued them. Existing Gemini CLI enterprise grants use `gemini_cli`; when `oauth_profile` is absent from an imported or stored bundle, it defaults to `gemini_cli`. New Gemini subscription sign-ins and reconnects use `antigravity`.

The Antigravity profile is configured under `[oauth.antigravity]`. The operator MUST provide both `client_id` and `client_secret`; there is no built-in Antigravity client credential. Starting a Gemini subscription sign-in or refreshing an existing Antigravity credential returns `oauth_client_not_configured` until both keys are set:

| Key | Default |
| --- | --- |
| `client_id` | **Required; no default** |
| `client_secret` | **Required; no default** |
| `authorize_url` | `https://accounts.google.com/o/oauth2/v2/auth` |
| `token_url` | `https://oauth2.googleapis.com/token` |
| `userinfo_url` | `https://www.googleapis.com/oauth2/v2/userinfo?alt=json` |
| `redirect_uri` | `http://localhost:51121/oauth-callback` |
| `scopes` | `https://www.googleapis.com/auth/cloud-platform`, `https://www.googleapis.com/auth/userinfo.email`, `https://www.googleapis.com/auth/userinfo.profile`, `https://www.googleapis.com/auth/cclog`, `https://www.googleapis.com/auth/experimentsandconfigs` |
| `code_assist_url` | `https://daily-cloudcode-pa.googleapis.com` |
| `user_agent` | `antigravity/hub/2.24.0 (aidev_client; os_type=darwin; arch=arm64; cl=1000335682)` |

The existing `[oauth.gemini]` section remains the `gemini_cli` profile. Keep client secrets out of source control and logs. Antigravity quota polling uses Code Assist `retrieveUserQuotaSummary`, with the same parser and fallback behavior as Gemini CLI sign-ins. It reports the same four windows: Gemini models have 5-hour (`gemini_5h`) and weekly (`gemini_7d`) windows; Claude and GPT-OSS models have 5-hour (`third_party_5h`) and weekly (`third_party_7d`) windows.

## Warm-up models

The optional `[warmup]` section selects the minimal request models used for OpenAI and Gemini OAuth warm-up. Anthropic uses its fixed Haiku warm-up model.

```toml
[warmup]
openai_model = "gpt-6.1-sol"
gemini_model = "gemini-2.5-flash-lite"
gemini_antigravity_model = "gemini-3.8-flash-tiered"
gemini_third_party_model = "claude-sonnet-5-5-low"
muse_model = "muse-spark-1.3"
```

`openai_model` defaults to `gpt-6.1-sol`. `gemini_model` defaults to `gemini-2.5-flash-lite` and is used only for the primary lane of Gemini CLI credentials. `gemini_antigravity_model` defaults to `gemini-3.8-flash-tiered` and is used for the primary lane of Antigravity credentials. Each primary-lane model must belong to its profile's Gemini models quota group; a model outside that group, such as `gemini-2.5-flash-lite` on Antigravity, returns 200 but does not start the five-hour or weekly window. Antigravity model IDs carry a variant suffix such as `-tiered` or `-high`. Google retires IDs without notice, and a retired ID fails every warm-up with 404 `not_found`.

`gemini_third_party_model` defaults to `claude-sonnet-5-5-low`. Gemini upstreams on the Antigravity profile use it to warm the Claude and GPT quota group (`third_party_5h`, `third_party_7d`). The model must belong to that group, which Google lists in the quota response (currently Claude Opus 5.5 and Claude Sonnet 5.5); an older model such as `claude-sonnet-4-6` returns 200 but does not start either window. The value must start with `claude-` or `gpt-oss-`; any other value fails at config load.

`muse_model` defaults to `muse-spark-1.3`. Muse Code subscriptions use it only when you turn on their warm-up.

## Cache keepalive

Cache keepalive is configured per principal. The principal object controls whether the feature is enabled, its lead times, maximum refresh count, maximum duration, snapshot size, and classifier options.

For GPT-5.6+ Responses, enable both `cache_keepalive.enabled` and `cache_keepalive.classifier.openai_responses_enabled`. The documented `prompt_cache_options.ttl` is `"30m"` by default or `"12h"`; a supported input breakpoint may override that lifetime. Only eligible 30-minute prefixes with sufficient native cached-token evidence and refresh budget schedule renewals. A selected 12-hour prefix records a not-tracked decision because reads do not restart its clock. Legacy `prompt_cache_retention` is a separate policy. See the [keep-alive operator guide](https://github.com/isac322/cc-lb/blob/master/docs/cache-keepalive-operator.md) for limits and renewal costs.

## Scheduler storage

Use SQLite for local or bounded single-node operation. Use Postgres when multiple replicas must share durable job claims, idempotency keys, and cache-keepalive fences.

After changing scheduler or affinity retention settings, restart the server so all workers use the same startup policy.

## PostgreSQL connection pooling and PgBouncer

The main storage pool and the scheduler query pool connect to `storage.url` (`scheduler.separate_pool.max_connections` on worker/standalone roles, capped at `min(max_connections, 2)` with `min_connections = 0` on proxy-only and standalone admin `EnqueueOnly` roles). Session-pinned operations — runtime change and live-tail `LISTEN/NOTIFY` listeners, the shared scheduler `PostgresInsertFanout` listener, startup migrations, and advisory locks — use `storage.pool.listener_url` (defaulting to `storage.url` when omitted). Both URLs must resolve to the same PostgreSQL database and application schema.

When `storage.url` points at PgBouncer in transaction pooling mode, enable `storage.pool.pgbouncer_transaction_pooling = true` and set `storage.pool.listener_url` to a direct PostgreSQL DSN:

- PgBouncer 1.21 or newer is required with `max_prepared_statements > 0` (at least `storage.pool.statement_cache_capacity`, `>= 200` recommended). `storage.pool.statement_cache_capacity` defaults to `100` under transaction pooling, and `0` is rejected because SQLx 0.9 still sends named `Parse`+`Sync` before `Bind`.
- Session-level `SET` statements (`statement_timeout`, `idle_in_transaction_session_timeout`, and `search_path`) are skipped in `after_connect`. Configure timeouts on PgBouncer or PostgreSQL, and keep `hstore` visible on the pooled role's default `search_path` (fresh PgBouncer setups install `hstore` in a writable schema on the pooled query role's `search_path`, preferring `public` when visible and writable, before switching to `cc_lb_scheduler`; legacy `cc_lb_scheduler.hstore` installations are never auto-relocated on startup—either include `cc_lb_scheduler` on the pooled role's `search_path` or run `ALTER EXTENSION hstore SET SCHEMA public;` after verifying every active unpooled role has `USAGE` on `public`, while unpooled setups keep fresh installations in `cc_lb_scheduler` and include any pre-installed `hstore` schema on query connections).
- Budget direct sessions on PostgreSQL alongside pooled capacity: each replica opens up to `2` pooled storage `listener_pool` connections (`min = 0`), `2` scheduler `listener_pool` connections (`min = 0`), runtime change/live-tail `PgListener` session(s) (`1`), and `1` shared `PostgresInsertFanout` `PgListener` session on worker replicas.

## PostgreSQL TLS

Storage connections (the primary `storage.url` pool and the direct `storage.pool.listener_url` pool) and scheduler connections (the `storage.url` query pool and the direct `storage.pool.listener_url` setup/listener pool) resolve TLS mode independently. Storage connections, including startup preflight, use `storage.pool.sslmode`. Scheduler connections use `scheduler.separate_pool.sslmode`; they do not inherit `storage.pool.sslmode`.

For each pool, TLS mode follows this precedence:

1. An explicit pool `sslmode` overrides the URL mode.
2. If the pool setting is omitted, the URL's `sslmode` or `ssl-mode` query parameter applies.
3. If neither specifies a mode, cc-lb uses `prefer`, even when `PGSSLMODE` is set.

Omit each pool's `sslmode` to inherit the URL policy. An explicit `prefer` or `disable` intentionally overrides even a strict URL mode such as `require`, `verify-ca`, or `verify-full`; remove a redundant `prefer` when the URL should control TLS.

After upgrading, a strict URL mode takes effect wherever the pool setting is omitted. Connections that previously relied on the implicit `prefer` fallback may fail until the database and client TLS configuration satisfy that policy.

## Upstream affinity

Learned upstream affinity bindings are retained for 7 days from their last successful binding by default. Ordinary replay reads do not refresh the timestamp, so bindings older than `ttl_days` become unavailable on lookup (and are periodically purged): most affinity-pinned operations then fail closed with `409` (`upstream_affinity_unavailable`), while reasoning-only requests may still enter `unknown_openai_reasoning = "hybrid"` recovery and unrecorded `GET/DELETE /v1/responses/{id}` lookups may fall back to the single-account rule when unambiguous. Anthropic code-execution containers, stored OpenAI and xAI response IDs, and OpenAI conversations stay bound for at least 30 days, the providers' documented retention, even when `ttl_days` is shorter. Gemini `cachedContent` bindings follow the provider `expireTime`, Gemini interactions stay bound for at least 55 days, and Gemini Live resumption handles stay bound for 25 hours. Muse response IDs also last at least 30 days, videos last 30 days after completion, containers last 12 hours, and files follow `expires_after`. Muse files without an expiry and 3D jobs have bindings that do not expire.

When an OpenAI Responses request contains unowned `reasoning.encrypted_content` items (with `previous_response_id` and `conversation` absent or empty and no `compaction`/`compaction_summary` items), `unknown_openai_reasoning` selects `"hybrid"` (default) or `"fail_closed"`. Under `"hybrid"`, multiple eligible OpenAI upstreams strip unknown `reasoning` items upfront, while a single eligible upstream (or a resolved owner carrying unmatched pending `reasoning` items) tries verbatim first and retries once on the same upstream with only unowned `reasoning` items stripped when `400 invalid_encrypted_content` occurs before any response frame is emitted. `"fail_closed"` rejects unknown `reasoning.encrypted_content` with `409 upstream_affinity_unavailable`.

When an OpenAI Responses request references `reasoning.encrypted_content` whose recorded owner upstream is disabled, quota-exhausted (`subscription_hard_blocked`), or fails before generating a response (`429`, `401` after refresh, signer failure, or open circuit breaker)—with `previous_response_id`, `conversation`, `prompt`, `compaction`/`compaction_summary`, and account-owned file/container/vector-store/item references absent—`unavailable_openai_reasoning_owner` selects `"strip_and_failover"` (default) or `"fail_closed"`. Under `"strip_and_failover"`, cc-lb strips `reasoning.encrypted_content` items and routes HTTP and WebSocket turns onto another healthy non-exhausted eligible OpenAI upstream when one exists (never downgrading API-key-only public requests onto OAuth, relaying the owner's real response such as `429` if all replacements are exhausted, and failing closed with `409` only when the owner itself is unroutable and no replacement exists). On Codex backend WebSocket chained `previous_response_id` turns (`store != true`), exhaustion or a pre-`response.created` `429`/availability failure when a healthy OAuth replacement exists evicts the owner's in-session response affinity and returns `400 previous_response_not_found` so Codex replays full history onto the replacement account; public `/v1/responses` does not synthesize `previous_response_not_found` on `429`. When a later OpenAI Responses turn carries `reasoning.encrypted_content` items from both an earlier failed-over owner and the current surviving owner (with `previous_response_id`, `conversation`, `compaction`, and account-owned references absent), cc-lb selects the surviving eligible owner, strips stale items from earlier owners, and keeps the surviving owner's reasoning verbatim. `"fail_closed"` stays pinned to the owner (relaying `429`, or returning `409 upstream_affinity_unavailable` when unroutable). Affinity storage or persistence outages remain `503`.

The stripping and `compaction` rejection described above apply when the owner or the replacement is not an `openai_oauth` upstream. Between ChatGPT-subscription (`openai_oauth`) upstreams, encrypted conversation state is portable. In a December 2026 test, two ChatGPT Pro accounts accepted each other's `reasoning`, `compaction`, and `compaction_summary` items, and one account answered from a transcript the other had compacted. When the owner and the replacement are both `openai_oauth`, cc-lb therefore forwards these items unchanged instead of stripping them, `compaction` and `compaction_summary` no longer block the failover, mixed OAuth history goes to the latest healthy owner with every item kept, and `hybrid` sends unknown reasoning unchanged when every candidate is `openai_oauth`. If the replacement rejects the state with `400 invalid_encrypted_content`, cc-lb retries once with removable reasoning items stripped and otherwise relays the provider error. API-key destinations, explicit `store: true`, `previous_response_id`, `conversation`, account-owned references, and `fail_closed` keep the rules above. Accounts in different ChatGPT organizations were not tested.

```toml
[upstream_affinity]
ttl_days = 7
unknown_openai_reasoning = "hybrid"
unavailable_openai_reasoning_owner = "strip_and_failover"
```

## Request diagnostics

Request events store all 99 operational, latency-breakdown, and abnormal-stream-error scalar fields in typed relational columns. The `payload` column is dropped, so event reads have zero TOAST overhead. The deep diagnostic fields are `cache_breakpoints`, `cache_control_message_indices`, `routing_trace`, `iterations`, and `internal_errors`, plus the optional `native_cache` object, which is omitted when no native cache analysis is recorded. Serving-bundle `cache_breakpoints` retain at most 32 prefix candidates in total, including bounded `lookback_prefixes` and their breakpoint/content-block positions. These candidates are emitted only in the off-path diagnostics log, not stored in request-event rows.

The optional startup setting below emits one `cc_lb.request_diagnostics.v1` JSON line to stdout after each stored request event commits. The line also carries `thread_id`, `observed_session_id`, `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `duration_ms`, and `upstream_ttfb_ms`. The optional `cache_write_input_tokens`, `cache_write_input_tokens_30m`, and `cache_write_input_tokens_12h` integers are omitted when unreported or when the write component is invalid; a valid reported `0` is kept.

| Key | Default | Environment variable | Effect |
| --- | --- | --- | --- |
| `observability.request_diagnostics_log` | `false` | `CC_LB_OBSERVABILITY__REQUEST_DIAGNOSTICS_LOG` | Writes one diagnostics JSON line to stdout for each stored request event. |

```toml
[observability]
request_diagnostics_log = true
```

The setting is fixed at startup. `observability.log_redaction` and `observability.user_prompt_redaction` do not apply to diagnostics lines; producers redact internal error text and cap routing traces before persistence. See the [observability guide](/docs/operations/observability/#request-diagnostics-log) and the [request diagnostics runbook](https://github.com/isac322/cc-lb/blob/master/docs/runbook/request-diagnostics.md) for delivery and reconciliation boundaries.

## OpenAI OAuth public compatibility

The optional `[openai_oauth_compat]` section controls how public OpenAI requests are adapted for ChatGPT-subscription upstreams. Defaults apply server-wide and are read at startup; changing `cc-lb.toml` requires a process restart. Each key can override these settings through the admin API.

```toml
[openai_oauth_compat]
store_true = "coerce"
sampling = "drop"
logprobs = "drop"
truncation_auto = "emulate"
prompt_cache_in_memory = "drop"
prompt_cache_breakpoint = "drop"
prompt_cache_options = "drop"
system_message_type = "drop"
service_tier = "coerce"
web_search_preview = "coerce"
metadata = "drop_echo"
max_tool_calls = "drop"
background = "drop"
hosted_tools = "drop_tool"
compact = "emulate"
chat_n = "emulate"
chat_stop = "emulate"
chat_seed_penalties = "drop"
transcription = "disabled"
```

For `prompt_cache_breakpoint`, `prompt_cache_options` and `system_message_type`, choose `drop` to omit the field, `reject` to return a local 400, or `passthrough` to send it to Codex for validation. These settings apply independently. The cache settings cover only plain breakpoints under automatic caching and empty or implicit-only options. Explicit mode, custom lifetimes and unknown options keep their original meaning.

The alternatives are `coerce`/`reject` for `store_true`, `service_tier`, and `web_search_preview`; `drop`/`reject` for `sampling`, `logprobs`, `prompt_cache_in_memory`, `max_tool_calls`, `background`, and `chat_seed_penalties`; `emulate`/`drop`/`reject` for `truncation_auto` and `chat_stop`; `drop_echo`/`drop`/`reject` for `metadata`; `drop_tool`/`reject` for `hosted_tools`; `emulate`/`reject` for `compact` and `chat_n`; and `enabled`/`disabled` for `transcription`. Transcription is disabled by default because the upstream retains submitted audio for 30 days.

The separate `[openai_public_api]` section sets the realtime public API origin. `realtime_origin` defaults to `https://api.openai.com/` and is restart-only; cc-lb appends `/v1/realtime…` paths to it.

## Wasmtime plugin runtime

Configure WebAssembly plugin execution limits and URL origin policy under `[runtime.wasmtime]`:

```toml
[runtime.wasmtime]
execution_timeout_ms = 1000
shape_origin_policy = "selected_upstream_origin"
```

- `execution_timeout_ms` sets the per-call Wasmtime epoch preemption timeout in milliseconds (default `1000`, valid range `10..=30000`) for both admission probes and proxy-path hook calls. The 10ms epoch ticker sets a deadline of `ceil(execution_timeout_ms / 10) + 1` ticks to account for 10ms rounding and the partial initial tick (for example, `11ms` yields 3 ticks), so nominal preemption occurs between `(ceil(execution_timeout_ms / 10)) * 10ms` and `(ceil(execution_timeout_ms / 10) + 1) * 10ms` depending on ticker phase (e.g. `20–30ms` for `11ms`), plus OS ticker scheduling delay.
- `shape_origin_policy` defaults to `"selected_upstream_origin"`, rejecting any shaped URL whose origin differs from the selected upstream's `base_url`; set `"unrestricted"` only when shape plugins must redirect requests cross-origin.
- Router filter and request-shaping stages fail closed: Wasmtime store/instance pool saturation returns HTTP `503` with `Retry-After: 1`, and plugin traps, timeouts, runtime errors, or invalid filter outputs return HTTP `502` without dispatching upstream or falling back to raw passthrough.

## Proxy ingress, body, and upstream timeouts

Optional startup bounds protect the proxy accept path, response-transformation buffering, outbound TCP/WebSocket connects, and open upstream connections:

```toml
[listener.tls]
cert_path = "/etc/cc-lb/tls/tls.crt"
key_path = "/etc/cc-lb/tls/tls.key"
handshake_timeout_secs = 10

[body]
max_buffered_response_bytes = 104857600

[timeouts]
upstream_connect_secs = 30
upstream_keepalive_interval_secs = 30
upstream_keepalive_timeout_secs = 20
```

`[listener.tls]` always needs `cert_path` and `key_path`. Leave the section out if cc-lb does not terminate TLS.

| Key | Default | Constraint | Effect |
| --- | --- | --- | --- |
| `listener.tls.handshake_timeout_secs` | `10` | `>= 1` | Bounds each incoming TLS handshake off the accept loop. |
| `body.max_buffered_response_bytes` | `104857600` (`100 MiB`) | `>= 1` | Caps ordinary buffered response transforms so malformed huge responses fail closed with `502`. |
| `timeouts.upstream_connect_secs` | `min(30, max(1, timeouts.upstream_total_secs))` (`30` with default `600`) | `>= 1` and `<= max(1, timeouts.upstream_total_secs)` | Bounds TCP and WebSocket connect attempts across shared HTTP and WebSocket upstreams; omitted values clamp to the effective total timeout so legacy `upstream_total_secs = 0` keeps a `1` s connect timeout. |
| `timeouts.upstream_keepalive_interval_secs` | `30` | `0..=3600` | Sends an HTTP/2 PING when an upstream connection has received nothing for this long. `0` sends none. |
| `timeouts.upstream_keepalive_timeout_secs` | `20` | `1..=3600` | Closes the connection, and ends every response on it, when the PING gets no answer in this time. |

cc-lb needs the PING to notice a connection that a NAT gateway, firewall, or network change dropped without a signal. The two settings apply to proxied HTTP/2 requests, not to HTTP/1.1 or WebSocket connections, or to background calls such as token refresh. Change them when your network needs it:

- Set the interval to `0` if a gateway in `base_url` closes connections because of PINGs.
- Shorten the interval if your network drops connections that are quiet for less than 30 seconds.
- Raise the timeout if large uploads break off on a slow link, where the PING waits behind the upload.

Until the PING fails, a new request can still join the dead connection. cc-lb stops reusing a connection 90 seconds after its last request, so keep the sum below that. A longer check comes too late to protect requests that follow a quiet period.

## Upstream workload identity

With `[upstream_wif]`, cc-lb signs in to Anthropic, OpenAI, Gemini, or Vertex AI with short-lived tokens from the identity it runs under, so you store no provider key. Declare the identities here, then choose one when you connect an upstream.

This example reads a mounted token file:

```toml
[upstream_wif]
enabled = true
allowed_file_roots = ["/var/run/secrets/cc-lb"]

[[upstream_wif.identities]]
id = "prod-file"
kind = "file"
path = "/var/run/secrets/cc-lb/token"
fixed_audience = "https://api.anthropic.com"
allowed_providers = ["anthropic"]
```

This one requests tokens from the Kubernetes API:

```toml
[upstream_wif]
enabled = true
allow_k8s_token_request = true

[[upstream_wif.identities]]
id = "prod-k8s"
kind = "k8s_token_request"
namespace = "cc-lb"
service_account = "cc-lb"
expiration_seconds = 3600
```

`[upstream_wif]` decides which sources cc-lb may use. Every source is off by default:

| Key | Default | Effect |
| --- | --- | --- |
| `enabled` | `false` | Turns workload identity on. |
| `allowed_file_roots` | none | Absolute directories from which `file` identities may read. |
| `allow_k8s_token_request` | `false` | Allows `k8s_token_request`. |
| `allow_cloud_metadata` | `false` | Allows `gcp_metadata`, `aws_sts`, and `azure_imds`. |
| `allow_spiffe_socket` | `false` | Allows `spiffe_socket`. |
| `spiffe_socket_path` | none | Absolute path of the SPIFFE Workload API socket. |
| `allowed_upstream_hosts` | none | Additional hosts that may receive the tokens, for upstreams with a custom `base_url`. Use lowercase names without scheme, port, or wildcard. |

Each `[[upstream_wif.identities]]` entry accepts these fields:

| Field | Meaning |
| --- | --- |
| `id` | Required and unique. Upstreams refer to the identity by this value. |
| `label` | Name shown in the admin web. Defaults to `id`. |
| `kind` | Required. One of the kinds below. |
| `allowed_providers` | Any of `anthropic`, `openai`, `gemini`, and `vertex`. Empty allows every provider the kind supports. |
| `fixed_audience` | The audience already set in the token, usually for a mounted file. It must match the audience registered with the provider. |
| `issuer_url` | The token issuer's `https://` URL, shown in the setup guide. |
| `jwks_public_hint` | Whether the provider can reach the issuer's public keys over the internet. Used in the setup guide. |

| Kind | Its fields |
| --- | --- |
| `file` | `path` (required), inside one of `allowed_file_roots` |
| `k8s_token_request` | `namespace` and `service_account` (both required), `expiration_seconds` (at least `600`) |
| `gcp_metadata` | `service_account`, an email address or `default` |
| `aws_sts` | `region`. Works only with `gemini` and `vertex`. |
| `azure_imds` | At most one of `client_id`, `object_id`, and `msi_res_id` |
| `spiffe_socket` | `spiffe_id`, `socket_path` |

cc-lb does not start if an entry has a field that belongs to another kind.

## Federated proxy authentication

The optional `[federation]` section configures RFC 7523 token-exchange defaults and optional startup bootstrap issuers and mapping rules:

```toml
[federation]
enabled = true
token_issuer = "cc-lb"
allow_loopback_jwks_http = false
```

- `enabled` (default `true`): enables `POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token`.
- `token_issuer` (default `"cc-lb"`): issuer claim (`iss`) stamped on minted short-lived Ed25519 proxy bearer tokens.
- `allow_loopback_jwks_http` (default `false`): permit HTTP loopback `issuer_url` / `jwks_uri` endpoints for isolated local tests.
- `[[federation.issuers]]` and `[[federation.rules]]`: optional declarative bootstrap entries (`name`, `issuer_url`, `audiences`, `jwks_uri`/`inline_jwks`, `mapping_mode`, `match_claims`, `jit_template`, default `token_ttl_secs = 900`). See [Federated auth (OIDC/WIF)](/docs/operations/federation/).
- `[federation.rules.match_claims].audiences_any`: optional list of issuer-approved audiences. A token must carry at least one of these values in its string or array `aud` claim. Omit the field or use `[]` for no additional restriction. Without an exchange hint, the server selects the single most specific matching rule or denies access. Rule names do not affect selection.
