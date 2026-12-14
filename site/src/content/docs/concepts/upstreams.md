---
title: Upstreams
description: Compare Anthropic, OpenAI, Gemini, Vertex, and xAI upstream credentials, proxy routes, and warm-up eligibility.
slug: docs/concepts/upstreams
---

An upstream is a named destination in the database-backed runtime view. cc-lb supports these upstream kinds:

| Kind | Credential path | Default warm-up |
| --- | --- | --- |
| `anthropic_api_key` | Operator-supplied Anthropic API key | Disabled; API-key warm-up is unsupported |
| `anthropic_oauth` | Admin-managed Anthropic OAuth connect flow | Enabled; requires credentials before sending |
| `openai_api_key` | Operator-supplied OpenAI API key | Disabled; API-key warm-up is unsupported |
| `openai_oauth` | Admin-managed OAuth sign-in or imported OpenAI OAuth token bundle | Enabled; requires credentials before sending |
| `gemini_api_key` | Operator-supplied Gemini API key | Disabled; API-key warm-up is unsupported |
| `gemini_oauth` | Antigravity subscription sign-in or imported Gemini OAuth token bundle; existing Gemini CLI enterprise grants retain their profile | Enabled; requires credentials before sending |
| `vertex_api_key` | Express or regional project-bound Vertex API key | Disabled; Vertex warm-up is not applicable |
| `vertex_credential` | Regional Vertex service-account, authorized-user, or impersonated-service-account JSON | Disabled; Vertex warm-up is not applicable |
| `xai_api_key` | Operator-supplied xAI API key; defaults to `https://api.x.ai/` | Disabled |
| `xai_oauth` | Grok subscription device sign-in or imported token bundle; defaults to `https://cli-chat-proxy.grok.com/` | Disabled |

The pool can contain all supported kinds. cc-lb selects only enabled candidates compatible with the request's provider and operation that satisfy principal and routing constraints. OAuth warm-up starts eligible subscription quota windows; neither Vertex nor xAI participates in warm-up, subscription quota, or keepalive. Express and regional Vertex API-key targets have no cached-content, model-catalog, or Live support because Google rejects API keys for those operations; regional credentials add approved cache, publisher catalog, and Live routes. See the [warm-up reference](/docs/reference/source/upstream-warmup/) for provider-specific windows and limits.

## Native route families

| Provider | Shared routes |
| --- | --- |
| Anthropic | `POST /v1/messages`, `POST /v1/messages/count_tokens` |
| OpenAI | `POST /v1/responses`, `GET /v1/responses` WebSocket |
| Gemini | `POST /v1beta/models/{model}:generateContent`, `POST /v1beta/models/{model}:streamGenerateContent`, `POST /v1beta/models/{model}:countTokens` (also under `/v1/models/{model}`) |

Provider-prefixed routes use `/anthropic/v1/...`, `/openai/v1/...`, or `/gemini/v1beta/...` (Gemini model catalogs and model actions also work under `/gemini/v1/...`). The [runtime endpoint reference](/docs/reference/source/runtime-management/#proxy-capability-boundary) lists supported operations and credential restrictions.

xAI uses `/xai/v1/` for Responses, Chat Completions, compaction, synchronous image generation (`/xai/v1/images/generations`), and model/image-model list/detail (`/xai/v1/models`, `/xai/v1/image-generation-models`). Responses WebSocket mode, stored responses (`store: true`), external resource requests (`collections_search`, `attachment_search`, `input_file`/`file_id`), and image endpoints require the public API host (`api.x.ai` or `*.api.x.ai`) and exclude `cli-chat-proxy.grok.com`. Requests referencing external resources without a prior `previous_response_id` binding require a single eligible `api.x.ai` owner (rejecting ambiguous multi-account pools with `409 Conflict` and keeping failover disabled), while stateless built-in tools (`web_search`, `x_search`, `code_execution`, `mcp`) with `store: false` keep soft session affinity and normal failover. Synchronous image generation rejects `"deferred": true` pre-dispatch with `400`. See the [xAI endpoint reference](/docs/reference/source/runtime-management/#xai-endpoint-reference) for the OAuth `base_url` override. Unscoped `/v1/responses` stays OpenAI-only.

cc-lb does not translate between providers or act as a universal multi-provider gateway. Vertex AI Gemini is supported through `vertex_api_key` and `vertex_credential`; Express and regional API-key targets support generate/stream/countTokens only because Google rejects API keys for cached-content create, publisher model-catalog list/get, and Live. Regional credential targets additionally support approved cached-content create/use, publisher model-catalog list/get, and Live routes through Vertex. The catalog is a minimal publisher projection, not entitlement-aware; explicit cached-content billing remains Vertex-controlled, and regional credential deployments should use least-privilege service accounts. Bedrock remains unsupported; ambient ADC/metadata-server credentials, external-account files, and account-bound provider-management APIs remain outside scope.

## OpenAI OAuth public operations

`openai_oauth` supports public Responses requests through translation, emulation, and response-shape conversion. Backend-shaped Codex requests remain byte-identical and pinned to their owning account. Public Responses, Chat Completions, models, compaction, input-token counting, images, realtime calls, and (when enabled) transcription are served as described in the [runtime endpoint reference](/docs/reference/source/runtime-management/#openai-endpoint-reference). Chat Completions is translated to Responses; WebSocket lanes are emulated per subscription account.

Operations that require provider-owned state or have no subscription equivalent route only to an eligible `openai_api_key` upstream. This includes stored response/chat operations, account-owned resource families, hosted tools, prompts, background requests, and API-key-only families. Exactly one eligible API-key upstream is required for generic account-owned passthrough; cc-lb rejects when ownership cannot be chosen. It never translates requests across providers or fails over across an ownership boundary.

Public realtime forwarding uses the origin `https://api.openai.com/` by default and is configurable through the restart-only `openai_public_api.realtime_origin` setting. Subscription transcription is disabled by default; enabling it sends audio to the upstream dictation endpoint, which retains audio for 30 days. cc-lb stores no request or response data.

## Anthropic HTTP fallback between upstreams

For Anthropic HTTP requests, OAuth accounts that need a reconnect, and upstreams whose credentials failed to load, are left out of routing. If the chosen upstream cannot take a request because its credentials cannot be prepared or signed, or the provider answers `401` or `429`, cc-lb sends the same request to the next compatible upstream the routing filters pick: another OAuth account first, then an API key. A request tries at most three upstreams, and the last try goes to an API key when one is available. The client receives the last upstream's answer only when every allowed attempt fails.

cc-lb does not retry `400`, `403`, `5xx`, `529`, or connection failures on another upstream, because they either fail the same way everywhere or may already have reached the provider. Requests pinned to one account by web-search continuity stay on that account.

## Anthropic API-key upstreams

An API-key upstream stores a literal Anthropic API key supplied at create time:

```json
{
  "name": "primary-api-key",
  "kind": "anthropic_api_key",
  "base_url": "https://api.anthropic.com",
  "api_key_value": "sk-ant-..."
}
```

Send the key itself as `api_key_value` in the create request. cc-lb encrypts the credential for database storage and never returns the key; responses carry a masked `key_hint` such as `sk-ant-api03-...wxyz` instead. Keep plaintext credentials out of saved commands, shell history, and source control.

### Supported keys

| Key | Prefix | Result |
| --- | --- | --- |
| Console API key (workspace key) | `sk-ant-api03-` | Accepted after preflight |
| Personal or service-account key (identity-linked, all workspaces) | `sk-ant-usr-` | Accepted after preflight; needs a `workspace_id` |
| Admin API key | `sk-ant-admin` | Rejected with `key_admin`: it manages the org and cannot call models |
| Enterprise management key | `sk-ant-api01` | Rejected with `key_enterprise_scoped`: it has no inference access |
| OAuth access token | `sk-ant-oat01` | Rejected with `key_oat`: use an `anthropic_oauth` upstream instead |

Unknown prefixes are not rejected locally; the probes classify them.

### Preflight

Create and key, workspace, or `base_url` updates run preflight before anything is stored. `POST /admin/v1/upstreams/preflight` runs the same checks on a candidate key without saving it, and `POST /admin/v1/upstreams/{id}/preflight` re-checks a stored key. The inference probe goes to the configured `base_url`, the same host proxied traffic uses. A rejected key returns a remediation code, such as `key_invalid` for a `401`, with an operator message and nothing stored. Send `skip_preflight: true` to save a key the provider cannot be asked about; it is stored unverified until a re-check.

### Workspaces

A key created for one workspace is bound to it: Anthropic reports the workspace in a response header, and cc-lb rejects a `workspace_id` for it. A key created for **All workspaces** is org-scoped. Preflight answers `needs_workspace` with `workspace_required`, and the upstream must be saved with a `workspace_id` (`wrkspc_…`). cc-lb sends that id as `anthropic-workspace-id` on every proxied request. The proxy always strips a client-supplied `anthropic-workspace-id`.

`GET /admin/v1/upstreams/{id}/workspaces` lists the workspaces an org-scoped key can see. It works only when the key's account has the role to list them, and only on `https://api.anthropic.com`; otherwise copy the `wrkspc_…` id from the Console Workspaces page.

### Usage: reported or estimated

`GET /admin/v1/upstreams/{id}/usage` returns either `real` figures from Anthropic's usage report or `estimated` figures from cc-lb's own request log. Reported usage needs an org-scoped key, a linked account whose org role can read usage reports, and a `base_url` of exactly `https://api.anthropic.com`. Bound keys, custom endpoints, and accounts without the role stay estimated, and the response's `fix.code` names the change that would unlock reported usage. A background job refreshes reported usage every five minutes by default; when reports stop arriving, the last report is kept and marked stale.

Credits used are always an estimate at list price, because Anthropic reports tokens per key, not cost. Anthropic has no API for the credit balance, so cc-lb does not show one. When the upstream's latest request was refused for a billing reason (out of credits, a spend limit, the tier's monthly cap, or a payment problem), the month summary reports that billing stop. Any later request outcome that is not a billing refusal clears it, whether that request succeeded or failed for another reason.

### Endpoint and security

`base_url` must use `http` or `https` and must not contain credentials. Workspace lists and reported usage need the default endpoint, `https://api.anthropic.com`. Changing `base_url` does not require re-entering the key, so an admin who can edit an upstream can direct its stored key to any host. The change is audited with the old and new hosts and the key is re-checked at the new host.

API-key preflight and usage state do not affect `/readyz`.

## OpenAI and Gemini API-key upstreams

OpenAI and Gemini API-key upstreams use the same authenticated `POST /admin/v1/upstreams` create request as Anthropic. The request must include `name`, the provider-specific `kind`, and the literal provider key in `api_key_value`; `base_url` is optional and defaults as shown:

| Provider | `kind` | Default `base_url` | Credential field | `project_id` |
| --- | --- | --- | --- | --- |
| OpenAI | `openai_api_key` | `https://api.openai.com/` | `api_key_value` (OpenAI API key) | Optional; if supplied, it must be non-empty |
| Gemini | `gemini_api_key` | `https://generativelanguage.googleapis.com/` | `api_key_value` (Gemini API key) | Optional; if supplied, it must be non-empty |

cc-lb applies the stored credential using the provider-native signer: OpenAI requests use `Authorization: Bearer <key>`, and Gemini native requests use `x-goog-api-key: <key>`. Clients still authenticate to cc-lb with the issued proxy key.

For either kind, send a body such as:

```json
{
  "name": "provider-api-key",
  "kind": "openai_api_key",
  "base_url": "https://api.openai.com",
  "api_key_value": "replace-with-the-provider-api-key"
}
```

Change `kind` and `base_url` to `gemini_api_key` and `https://generativelanguage.googleapis.com` for Gemini. `project_id` is accepted for either API-key kind but is not required; Anthropic-only `workspace_id` is not used. The admin API preflights the key against the configured provider endpoint unless `skip_preflight` is requested, encrypts the stored credential, and returns only a masked key hint. The [runtime endpoint reference](/docs/reference/source/runtime-management/#proxy-capability-boundary) lists the provider-native routes and eligible API-key credentials.

Choose a model supported by the provider for the principal's `allowed_models`; the principal and proxy key are provider-neutral and do not require an Anthropic key. The request's model must match that allowed model and the provider-native route.

## OAuth upstreams

For an Anthropic, OpenAI, Gemini, or xAI (`xai_oauth`) OAuth upstream, use the authenticated [interactive provider OAuth flow](/docs/reference/admin-api/#oauth-flow): start the provider-specific draft, open the returned authorization or verification URL (follow the device-code instructions for OpenAI device mode or Grok/xAI), then complete it with the returned state token (and code where required).

OpenAI, Gemini, and xAI also accept imported OAuth token bundles through the authenticated admin API; see the [CLI/API OAuth bundle reference](/docs/reference/source/runtime-management/#cliapi-oauth-bundle-import) for provider-specific fields. Gemini subscription sign-in requires operator-configured [Antigravity client credentials](/docs/reference/configuration/#subscription-oauth-providers); Vertex uses its separate `vertex_api_key` or `vertex_credential` upstreams and does not use subscription OAuth or ambient ADC.

OAuth warm-up is opt-out after credentials exist for all three warm-up-eligible OAuth kinds (`anthropic_oauth`, `openai_oauth`, and `gemini_oauth`; `xai_oauth` excludes warm-up). Operators can disable it per upstream with an ETag-protected update.

The upstream list and detail header show the provider's plan name, including
ChatGPT plans and Gemini's reported paid tier. Claude's previous Max 20x and
Max 5x plans display as Ultra and Max. Unknown plan identifiers stay readable.
The detail header shows the account email and workspace or project identifier;
remaining account facts include the name when the provider supplies it.
Connection keeps endpoint details without repeating account identity.
See [subscription account metadata](/docs/reference/source/runtime-management/#subscription-account-metadata)
for field sources and background update behavior.


## Revision safety

Admin updates use optimistic concurrency. Read the current ETag or revision before an update, send it with `If-Match`, and handle `stale_revision` by reading the resource again. This prevents an older operator view from overwriting a newer runtime change.
