---
title: Admin API
description: Use authenticated endpoints to manage upstreams, principals, plugin chains, and status.
slug: docs/reference/admin-api
---

Admin endpoints require a credential from a configured admin authentication provider. A static-token provider accepts a Bearer token. See [admin access control](/docs/reference/source/runtime-management/#admin-access-control-rbac) for role assignment, enforcement, and break-glass recovery. Resource changes are database-backed and use optimistic concurrency.

The [consistency contract](/docs/reference/source/consistency-contract/) lists what a successful response guarantees for each admin action: which writes and audit records are durable, whether the serving replica's routing view is already rebuilt, and how other replicas and background work converge.

## Core resources

For principal totals, `GET /admin/v1/dashboard/usage` supports conditional
reads with `If-None-Match`. Send the last successful response's `ETag` for
the same query. A `304` means the totals still apply. Retry partial provider
failures without a validator.

`GET /admin/v1/upstreams` includes `subscription_plan` for subscription
accounts when the caller has `upstreams:read_account`. A `null` plan means
the information is unavailable. The same callers receive `account_email` when
it is known. For account details, use
`GET /admin/v1/upstreams/{id}/subscription-metadata`.

| Resource | Common endpoints |
| --- | --- |
| Upstreams | `POST /admin/v1/upstreams`, `GET /admin/v1/upstreams`, `PUT /admin/v1/upstreams/{id}`, `DELETE /admin/v1/upstreams/{id}` |
| Upstream credentials | `PUT /admin/v1/upstreams/{id}/api-key`, `PUT /admin/v1/upstreams/{id}/google-credential`, `PUT /admin/v1/upstreams/{id}/oauth-credential`, `PUT /admin/v1/upstreams/{id}/destination` |
| Principals | `POST /admin/v1/principals`, `GET /admin/v1/principals`, `PATCH /admin/v1/principals/{id}`, `PUT /admin/v1/principals/{id}/cache-keepalive` |
| Keys | `POST /admin/v1/principals/{id}/keys`, revoke through the key lifecycle endpoint |
| Plugins | `GET /admin/v1/plugins/registry`, `POST /admin/v1/plugins/wasm` |
| Federation | `GET`/`POST /admin/v1/federation/issuers`, `PATCH`/`DELETE /admin/v1/federation/issuers/{id}`, `GET`/`PUT /admin/v1/federation/connect`, `GET`/`POST /admin/v1/federation/rules`, `PATCH`/`DELETE /admin/v1/federation/rules/{id}`, `GET /admin/v1/federation/identities`, `DELETE /admin/v1/federation/identities/{id}`, `GET /admin/v1/federation/signing-keys`, `POST /admin/v1/federation/signing-keys/rotate`, `POST /admin/v1/federation/signing-keys/{kid}/retire` |
| Client setup | `GET /admin/v1/connect`, readable by every signed-in role |
| Status | `GET /admin/v1/status`, `GET /admin/v1/export` |


Create upstreams without credentials. Install or replace an API key with
`PUT /admin/v1/upstreams/{id}/api-key`, the current `ETag` in `If-Match`, and a
JSON body containing `api_key_value`. The writer accepts `skip_preflight` and,
for Anthropic, `workspace_id` or `clear_workspace_id`. It returns the updated
upstream with a new `ETag`, not the key.

All four credential writers accept optional `base_url` or `clear_base_url: true`
to change the destination in the same write. Without a replacement credential,
use `PUT /admin/v1/upstreams/{id}/destination` with the current `ETag` in
`If-Match`. Send `{"base_url":"https://gateway.example.com"}` or
`{"clear_base_url":true}` to restore the provider default. These routes map
to `upstream_credentials:update`. Ordinary upstream create and update reject
both destination fields.

JSON requests with a field that the route does not accept return `422` with
`"error": "validation_failed"` and the name in `field`. Nothing is changed.
`field` is `null` when a value has the wrong type.
The routes for Google, OAuth, and WIF credentials, `/destination`, upstream
links, the WIF checks, and `/federation/connect` return `400` instead. Imported
OAuth token files, plugin configuration, and configuration drafts may hold any
field.

You can send the response of `GET /admin/v1/principals/{id}`, its
`/router-terminal`, its `/allowed_models` (add `expected_revision`),
`GET /admin/v1/plugins/registry/{id}`, or `GET /admin/v1/federation/connect`
back to the write route of the same resource. Fields that the route cannot change must keep their current value.
`revision`, and a plugin's `refcount`, `supported_providers`, `provider_hooks`,
and `provider_hook_credential_kinds`, are ignored. To turn a principal on or
off, use `POST /admin/v1/principals/{id}/enable` or `/disable`. Remove
`cache_keepalive` from a principal before you send it back.

An upstream response cannot be sent back. Send only the settings you want to
change. `PATCH /admin/v1/plugins/registry/{id}` requires `label`; `null` clears it.
On an OpenAI WIF upstream, `clear_project_id: true` removes the project from the
reporting scope.

Principal create and PATCH reject `cache_keepalive`. To set or clear it, send
the `cache_keepalive` object or `null` to
`PUT /admin/v1/principals/{id}/cache-keepalive` with the current principal
`ETag` in `If-Match`.

### xAI upstream kinds

Create an `xai_api_key` upstream, then install the key through the API-key writer. The default endpoint is `https://api.x.ai/`. Create `xai_oauth` through the Grok device sign-in flow below or [import a token bundle](/docs/reference/source/runtime-management/#cliapi-oauth-bundle-import). OAuth defaults to `https://cli-chat-proxy.grok.com/` and accepts a per-upstream `base_url` override. Filter upstreams by `providers=xai`. Neither kind supports warm-up. See the [xAI endpoint reference](/docs/reference/source/runtime-management/#xai-endpoint-reference) for host and credential behavior.

### Muse upstream kinds

Create a `muse_api_key` upstream, then install a pay-as-you-go Meta Model API key through the API-key writer. It can serve any client. Create `muse_oauth` through the Muse device sign-in flow below or [import a credential](/docs/reference/source/runtime-management/#cliapi-oauth-bundle-import). It serves only Muse Code.

Both kinds default to `https://api.meta.ai/`. Filter upstreams by `providers=muse`. `muse_oauth` supports opt-in warm-up. Neither supports limit resets or workload identity federation. See the [Muse endpoint reference](/docs/reference/source/runtime-management/#muse-endpoint-reference).

### Upstream Vertex fields

Use these fields on `POST /admin/v1/upstreams` to create a Vertex upstream:

| Field | Type | Meaning |
| --- | --- | --- |
| `project_id` | string | Regional Google Cloud project identifier or number. |
| `location` | string | Primary regional Vertex location. |
| `fallback_locations` | string array | Optional ordered list of up to eight more locations. cc-lb may process requests there when the primary does not serve the model. When empty, `global` without a custom `base_url` also uses `us` and `eu`. |
| `express` | boolean | Selects the Vertex Express API-key target. |
| `api_version` | `"v1"` \| `"v1beta1"` | Vertex API path version. |
| `vertex_credential_type` | string | Required for `vertex_credential`: `service_account`, `authorized_user`, or `impersonated_service_account`. |

Regional targets require `project_id` and `location`. An Express target must
use `vertex_api_key` and omit both regional fields. Ordinary upstream updates
can edit regional target fields and `api_version`, but cannot switch the
target between Express and regional or install credentials.

On an update, omit `fallback_locations` to keep the list or send `[]` to clear
it. The list cannot contain duplicates or the primary location. Express targets
and upstreams with a custom `base_url` reject a non-empty list. Upgrade every
replica before setting it. See
[Vertex fallback locations](/docs/reference/source/runtime-management/#vertex-fallback-locations).

Install a `vertex_api_key` credential via `PUT /admin/v1/upstreams/{id}/api-key`.
For `vertex_credential`, use `PUT /admin/v1/upstreams/{id}/google-credential`
with the current `ETag` in `If-Match`. Send `google_credential` as a JSON
string and `vertex_credential_type` matching the supplied credential. This
write can change the stored type with the credential. Use
`skip_preflight: true` to skip the provider check.

`UpstreamResponse` includes a `vertex` object for Vertex upstreams:

```json
{
  "vertex": {
    "project_id": "my-project",
    "location": "us-central1",
    "fallback_locations": ["us"],
    "api_version": "v1",
    "express": false,
    "credential_type": "service_account",
    "quota_project_id": null
  }
}
```

The response omits credentials and credential principal identifiers.

Every mutating request should use the current ETag or revision when the endpoint documents one. Handle `409` conflicts by reading the latest resource and presenting the new state to the operator.

## OAuth flow

For non-interactive OpenAI, Gemini, xAI, or Muse OAuth setup, create the upstream
without credentials and install the bundle via
`PUT /admin/v1/upstreams/{id}/oauth-credential` with `If-Match`. The request
body contains `oauth_tokens` and, for Gemini, can also include `project_id`.
See the [import reference](/docs/reference/source/runtime-management/#cliapi-oauth-bundle-import).

OAuth draft start accepts `provider` values `anthropic`, `openai`, `gemini`, `xai`, or `muse`. Omitting `provider` keeps Anthropic compatibility. OpenAI defaults to `device_code`; OpenAI and Gemini also support `browser`. Paste-code providers return `flow: "paste_code"` and an `authorize_url`. OpenAI browser start returns `flow: "paste_code"`, `provider: "openai"`, `authorize_url`, and `state_token`; Gemini browser start returns `flow: "browser"`, `provider: "gemini"`, `authorize_url`, and `state_token`.

For xAI, `POST /admin/v1/oauth/draft/start` accepts `{"provider":"xai","flow":"device_code"}`. xAI supports device code only; it does not support browser callbacks. The response includes `flow: "device_code"`, `state_token`, `verification_url`, `user_code`, `poll_interval_secs`, and `expires_at_unix_secs`. Open the verification URL, enter the user code if prompted, and poll the draft completion endpoint with `state_token` until authorized.

Muse uses the same device-code steps with `{"provider":"muse","flow":"device_code"}` and has no browser callback. After approval, cc-lb exchanges the OAuth token for a Muse Code key and stores both encrypted. Meta reports no expiry, so the status shows none. Reconnect with the same Meta account email; a different account returns `409 account_mismatch`.

> [!IMPORTANT]
> A Muse Code subscription is [for use with Muse Code only](https://dev.meta.ai/docs/muse-code/subscriptions#about). cc-lb forwards Muse Code's identity headers and never creates them. Other clients need a pay-as-you-go key in a `muse_api_key` upstream.

Complete accepts `{ "state_token", "code" }` for paste flows. For OpenAI browser flow, `code` may be the full `http://localhost:1455/auth/callback?...` address copied from the browser or a bare authorization code. For Gemini browser flow, `code` may be the full `http://localhost:51121/oauth-callback?...` address or a bare authorization code. A callback URL with a different `state` returns `400 { "error": "state_mismatch" }`. OpenAI device completion may return `202` with `{ "status": "pending", "poll_interval_secs" }` until the account is authorized, then returns the credential metadata used by `from-oauth-draft`.

Reconnect uses the same provider-specific flow at `/admin/v1/upstreams/{id}/oauth/start` and `/complete`, selecting the provider from the existing upstream kind. OpenAI reconnect checks the ChatGPT account id; Gemini checks the Google account email. A different account returns `409 account_mismatch` without replacing the stored credential. Missing identity returns `missing_account_identity` or `missing_existing_identity`; a changed upstream revision returns `409 stale_revision`.

OpenAI device completion accepts a request containing only `state_token`. Respect `poll_interval_secs` before polling again. Provider throttling returns `429 slow_down`; expired and denied device codes return `400 device_code_expired` and `400 access_denied`. A `404` when starting device login returns `device_login_unavailable`; browser flow does not call the device endpoint.

New Gemini subscription sign-ins and reconnects use the Antigravity OAuth client. After Google approval, the browser lands on `http://localhost:51121/oauth-callback`; the page does not need to load. Copy the full URL from the address bar and paste it into the completion form. Existing Gemini CLI enterprise grants retain the `gemini_cli` profile; new subscription credentials use `antigravity`, and an absent profile defaults to `gemini_cli`. Google retired Gemini CLI consumer login on June 18, 2026; see the [transition announcement](https://developers.googleblog.com/an-important-update-transitioning-gemini-cli-to-antigravity/).

Antigravity completion uses `loadCodeAssist` and `onboardUser` with Antigravity metadata and the daily host `https://daily-cloudcode-pa.googleapis.com`. Usage polling calls `POST /v1internal:retrieveUserQuotaSummary` with `{"project":"<project-id>"}` and uses the same parser and fallback behavior as Gemini CLI sign-ins. It reports the same four windows: Gemini models have 5-hour (`gemini_5h`) and weekly (`gemini_7d`) windows; Claude and GPT-OSS models have 5-hour (`third_party_5h`) and weekly (`third_party_7d`) windows.

> [!WARNING]
> Google Antigravity Additional Terms [§6](https://antigravity.google/terms) prohibit using third-party software, tools, or services to access the Service with Antigravity OAuth. The terms state that this is a breach and may be grounds for suspension or termination of Antigravity and/or Gemini CLI accounts. Operators decide at their own risk whether to use this integration.

Creating an upstream from a completed draft stores the provider-specific credential and seeds both token refresh and subscription usage polling. OAuth endpoints remain behind admin authentication.

## OpenAI OAuth compatibility override

Principal create and update requests accept an optional `openai_oauth_compat` object. Its fields match the server `[openai_oauth_compat]` policy (`store_true`, `sampling`, `logprobs`, `truncation_auto`, `prompt_cache_in_memory`, `prompt_cache_breakpoint`, `prompt_cache_options`, `system_message_type`, `service_tier`, `web_search_preview`, `metadata`, `max_tool_calls`, `background`, `hosted_tools`, `compact`, `chat_n`, `chat_stop`, `chat_seed_penalties`, and `transcription`). Set only the fields that should differ; unset fields inherit the server default. Send `null` to clear the complete override. The effective policy is resolved for each request (and each Responses WebSocket frame). This field is returned by principal reads but is omitted from exports.

The three Responses input controls accept `drop`, `reject`, or `passthrough`. The cache controls apply only to automatic caching without a custom lifetime. See [configuration](/docs/reference/configuration/) for defaults.

## Warm-up

`warmup_enabled` is accepted for OAuth upstreams of kind `anthropic_oauth`, `openai_oauth`, `gemini_oauth`, and `muse_oauth`. `POST /admin/v1/upstreams` and OAuth sign-in create these upstreams with warm-up enabled by default, except `muse_oauth`, where you must turn it on. API-key upstreams reject the field. Warm-up requires stored OAuth credentials and `warmup_enabled`. It does not check `enabled`: to stop warm-up on an upstream that you turn off, set `warmup_enabled` to `false` too.

The admin upstream detail exposes the Warm-up toggle, status, manual **Fire now** action, and history for supported OAuth upstreams. `warmup_dialect_plugin` is available for all four of these OAuth kinds; the plugin must export the upstream provider's shape hook.

Warm-up runs in lanes, one per quota group. Every supported upstream has a `primary` lane. `gemini_oauth` upstreams also have a `third_party` lane for the Claude and GPT-OSS models, which only the Antigravity profile can serve.

- `GET /admin/v1/upstreams/{id}/warmup` returns `upstream_id`, `dialect_plugin`, and a `lanes` array. Each lane entry has `lane`, `eligible`, `ineligible_reason` (`null`, `profile_unsupported`, or `quota_group_absent`), `target_windows`, `next_scheduled_at_unix_secs`, `last_attempt`, and `recent_attempts` (the lane's last 10).
- `GET /admin/v1/upstreams/{id}/warmup/attempts` accepts optional `lane`, `status`, `limit`, `before` (pagination cursor), and `since_unix_secs` filters. `since_unix_secs` is a non-negative integer Unix timestamp, inclusive of attempts at that second, and combines with the other filters before pagination. Keep it unchanged when following `next_cursor`; omit it for all-time history. A negative value returns `400 invalid_warmup_since`. Every attempt includes `lane`; rows recorded before lanes existed read as `primary`.
- `POST /admin/v1/upstreams/{id}/warmup/fire-now` accepts an optional `lane` query parameter and defaults to `primary`. A lane the upstream kind does not have returns `400 warmup_lane_unsupported`; an unknown lane name returns `400 invalid_warmup_lane`. An ineligible lane sends nothing and records a `quota_group_unavailable` skip. The response includes `lane`.

`status.last_warmup_at_unix_secs` is the time any lane last succeeded. See [Upstream warm-up source notes](/docs/reference/source/upstream-warmup/) for scheduling details.

## Plugin chains

Newly created principals (both manual admin creation and Federation JIT provisioning) copy the configured template from `default_principal_plugin_chains_v1` (seeded initially with the built-in `subscription-preference` router entry). Manage the template via `/admin/v1/plugins/default-chains` and per-principal bindings via `/admin/v1/principals/{principal_id}/plugin-chain`. Registry reference counts include principal chains, default principal plugin-chain templates, and upstream warm-up dialect bindings. To delete a referenced plugin, read its `/references` endpoint, then call `POST /admin/v1/plugins/registry/{id}/delete-with-references` with `If-Match` and `X-Reference-Fingerprint`.

## Federated proxy authentication

Federation endpoints under `/admin/v1/federation/*` manage external OIDC issuers, JWT mapping rules (`jit_human` or `explicit_principal`), linked external identities, and Ed25519 token-signing keys. See [Federated auth (OIDC/WIF)](/docs/operations/federation/) for client exchange usage and the [consistency contract](/docs/reference/source/consistency-contract/) for mutation and dynamic-view convergence guarantees.

## Detail lookups

Keep-alive sessions, decisions, and request events use static detail paths with a required `id` query parameter:

| Resource | Endpoint |
| --- | --- |
| Keep-alive session or decision | `GET /admin/v1/principals/{principal_id}/cache-keepalive/detail?id=<encoded ID>` |
| Request event, including a keep-alive renewal | `GET /admin/v1/events/detail?id=<encoded ID>` |

Pass the original ID to `URLSearchParams` or an equivalent query encoder, such as Python's `urllib.parse.urlencode` or Rust's `url::form_urlencoded`. Encode the query value once; do not call `encodeURIComponent` before passing it to `URLSearchParams`.

```js
const sessionQuery = new URLSearchParams({ id: sessionId });
const eventQuery = new URLSearchParams({ id: eventId });
const sessionUrl = `/admin/v1/principals/${principalId}/cache-keepalive/detail?${sessionQuery}`;
const eventUrl = `/admin/v1/events/detail?${eventQuery}`;
```

Stored IDs, including composite IDs containing `/`, stay unchanged. Authentication, principal scoping, and response shapes are unchanged.

The old `/admin/v1/principals/{principal_id}/cache-keepalive/{session_or_decision_id}` and `/admin/v1/events/detail/{event_id}` routes are removed. Migrate direct scripts and API clients to the query endpoints. Event-detail audit entries use the static route `/admin/v1/events/detail` and retain the original ID in `payload.event_id`.

## Request event filters

The request-event endpoints accept `event_kind` as a comma-separated value or as repeated query keys. Both forms select the same set of effective event kinds:

```text
event_kind=messages,openai_responses
event_kind=messages&event_kind=openai_responses
```

The filter applies to recent rows, histogram buckets, delta pages, SSE backfill, and live partial and final updates. Any unknown or empty entry returns `400 {"error":"invalid_event_kind"}`. Omitting `event_kind` preserves the default exclusion of cache-keepalive renewal events. `source_kind` remains conjunctive when supplied with `event_kind`.

## Request event diagnostic fields

Request events are stored in `request_events_v1` with all 99 operational, latency-breakdown, and abnormal-stream-error scalar fields in typed relational columns. The `payload` column is dropped, so `GET /admin/v1/events/detail?id=<encoded ID>`, `GET /admin/v1/events/delta`, and final updates on `GET /admin/v1/events/stream` read the committed relational representation directly with zero TOAST overhead.

The optional `observability.request_diagnostics_log` setting additionally emits a `cc_lb.request_diagnostics.v1` stdout line after the row commits. Each line carries the deep diagnostic fields `cache_breakpoints`, `cache_control_message_indices`, `routing_trace`, `iterations`, and `internal_errors`, plus the outcome and session-correlation fields `thread_id`, `observed_session_id`, `input_tokens`, `output_tokens`, `cache_read_input_tokens`, `cache_creation_input_tokens`, `duration_ms`, and `upstream_ttfb_ms`. Serving-bundle `cache_breakpoints` retain at most 32 prefix candidates in total, including bounded `lookback_prefixes` and their breakpoint/content-block positions; these remain outside request-event rows and admin event reads. Optional fields are omitted when absent: `native_cache` when no native cache analysis is recorded. `cache_write_input_tokens`, `cache_write_input_tokens_30m`, and `cache_write_input_tokens_12h` are omitted when unreported or when the write component is invalid; a valid reported `0` is emitted as `0`.
