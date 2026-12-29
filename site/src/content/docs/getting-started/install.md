---
title: Install and configure
description: Create an upstream, principal, proxy key, and first authenticated request.
slug: docs/getting-started/install
---

After the [binary or container setup](/docs/getting-started/), cc-lb keeps upstreams, principals, proxy keys, and plugin chains in database-backed runtime state. These examples use the static admin Bearer token configured at startup. For deployments with multiple operators, see [admin access control](/docs/reference/source/runtime-management/#admin-access-control-rbac).

The examples below use `http://127.0.0.1:9090` for the admin API and `http://127.0.0.1:8080` for the proxy. For a container deployment, use the host address and published ports you selected. In a [split deployment](/docs/getting-started/#split-control-plane-and-data-plane-deployment), `cc-lb-admin` serves `:9090` and `cc-lb-proxy` (`--role proxy-worker` or `--role proxy`) serves `:8080` (and replica proxy ports) against the shared PostgreSQL database; all resource and proxy calls below follow the same contracts, except `POST /admin/v1/config/save` stays read-only (`409 file_not_writable`) on `cc-lb-admin` in favor of draft validation and TOML download.

The walkthrough below uses a static proxy key for quick testing (or open `/connect` in the Admin Web UI for copy-paste workstation setup snippets and agent prompts covering both **Static proxy key** and **Federation**). For teams, SSO, or CI workloads that exchange short-lived OIDC/WIF tokens instead of static keys, see [Federated proxy authentication](/docs/operations/federation/).

The complete Anthropic API-key flow is shown first; the same admin create endpoint also accepts OpenAI, Gemini, xAI, and Muse API-key kinds below.

## Load the admin token

The commands below read `CC_LB_ADMIN_TOKEN` from your shell. In the terminal where you will run them, go to the directory that holds the `.env` file from the setup and load it:

```bash
set -a
. ./.env
set +a
```

## Create an Anthropic API-key upstream

First create the upstream without a credential:

```bash
curl -fsS -i -X POST http://127.0.0.1:9090/admin/v1/upstreams \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"name":"primary-api-key","kind":"anthropic_api_key"}'
```

Use a standard Console API key, such as a workspace key `sk-ant-api03-…` or
a personal or service-account key `sk-ant-usr-…`. Admin keys, Enterprise
management keys, and OAuth tokens cannot serve inference. If the key was
created for **All workspaces**, include `"workspace_id":"wrkspc_…"` in the
credential request below. See [key types and workspaces](/docs/concepts/upstreams/#anthropic-api-key-upstreams).

### Install the API key

Copy the new upstream's `id` and the exact `ETag` from the `201` response.
Prepare a private `provider-key.json` file with the following shape and
replace the placeholder with the real key:

```json
{"api_key_value":"<PROVIDER_API_KEY>"}
```

To use a custom endpoint, add `"base_url":"https://gateway.example.com"` to this file. The create request does not accept it.

```bash
UPSTREAM_ID='<id from create response>'
UPSTREAM_ETAG='<ETag from create response>'

curl -fsS -i -X PUT "http://127.0.0.1:9090/admin/v1/upstreams/${UPSTREAM_ID}/api-key" \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "If-Match: $UPSTREAM_ETAG" \
  -H "Content-Type: application/json" \
  --data-binary @provider-key.json
```

cc-lb verifies the credential against the configured endpoint, encrypts it at
rest, and returns `200` with a masked key hint and a new `ETag`. If the
provider rejects the key, the upstream remains and the key is not saved.
For `workspace_required`, add the workspace to the credential request.
Keep the file out of source control and remove it after installing the key.

## Create an OpenAI, Gemini, xAI, or Muse API-key upstream

Use the same `POST /admin/v1/upstreams` request with the body for your provider.
Each uses the listed default unless you send `base_url` with the key. OpenAI and Gemini accept an optional
non-empty `project_id`. None of these kinds use `workspace_id`.

| Provider | Create body | Default `base_url` |
| --- | --- | --- |
| OpenAI | `{"name":"openai-api-key","kind":"openai_api_key"}` | `https://api.openai.com/` |
| Gemini | `{"name":"gemini-api-key","kind":"gemini_api_key"}` | `https://generativelanguage.googleapis.com/` |
| xAI | `{"name":"xai-api-key","kind":"xai_api_key"}` | `https://api.x.ai/` |
| Muse | `{"name":"muse-api-key","kind":"muse_api_key"}` | `https://api.meta.ai/` |

For Muse, create a pay-as-you-go key in Meta's Model API dashboard. Do not copy the key that Muse Code uses for a subscription; Meta limits it to the Muse Code client.

[Install the API key](#install-the-api-key) with the new upstream's ID and
`ETag`, using the key for the selected provider.

## Create a Vertex upstream

Set the [Vertex target fields](/docs/reference/admin-api/#upstream-vertex-fields)
when creating the upstream. Install an Express or regional `vertex_api_key`
credential through the API-key writer. For a regional `vertex_credential`,
set `vertex_credential_type` at creation and use
`PUT /admin/v1/upstreams/{id}/google-credential` with `If-Match` and a JSON
body containing `google_credential` (the credential JSON encoded as a
string) and its `vertex_credential_type`.

## Connect an OAuth upstream

For interactive setup, use the [provider OAuth flow](/docs/reference/admin-api/#oauth-flow).
To import an OpenAI, Gemini, xAI, or Muse token bundle, create the upstream, then
call `PUT /admin/v1/upstreams/{id}/oauth-credential`. The
[CLI/API OAuth bundle guide](/docs/reference/source/runtime-management/#cliapi-oauth-bundle-import)
covers the request body and CLI command.
Gemini subscription sign-in requires operator-configured [Antigravity client
credentials](/docs/reference/configuration/#subscription-oauth-providers) and
carries the [Antigravity terms warning](/docs/reference/admin-api/#oauth-flow).

A Muse Code subscription (`muse_oauth`) serves only the Muse Code client.
Add a `muse_api_key` upstream for every other client.

## Create a principal and proxy key

Create a principal with the model and limits it may use:

```bash
curl -X POST http://127.0.0.1:9090/admin/v1/principals \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "name": "team-default",
    "kind": "machine",
    "allowed_models": ["claude-sonnet-4-5-20250929"],
    "default_limits": []
  }'
```

The example selects an Anthropic model. For an OpenAI, Gemini, xAI, or Muse upstream, set `allowed_models` to a model that the selected provider supports (for example, a model returned by that provider's supported model catalog) and use that same model in the provider-native request. The principal only needs the proxy key; it does not need an Anthropic credential.

When the proxy key is issued, use the provider-native route for the selected model (or open `/connect` in the Admin Web UI to generate ready-to-paste client configs and prompts): OpenAI Responses at `/openai/v1/responses`, Gemini generation at `/gemini/v1beta/models/{model}:generateContent`, xAI Responses at `/xai/v1/responses`, or Muse Responses at `/muse/v1/responses`. The [runtime endpoint reference](/docs/reference/source/runtime-management/#proxy-capability-boundary) lists the request operations and credential eligibility.

Issue a proxy key for that principal and save the returned plaintext key when it is shown. The server stores only the protected representation and does not rewrite local key files for you:

```bash
curl -X POST http://127.0.0.1:9090/admin/v1/principals/<PRINCIPAL_ID>/keys \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{}'
```

## Send a first Anthropic Messages request

For this Anthropic-specific example, use the issued proxy key on the proxy listener, not the admin listener:

```bash
export CC_LB_PROXY_KEY="replace-with-the-issued-proxy-key"

curl http://127.0.0.1:8080/v1/messages \
  -H "x-api-key: $CC_LB_PROXY_KEY" \
  -H "anthropic-version: 2023-06-01" \
  -H "content-type: application/json" \
  -d '{
    "model": "claude-sonnet-4-5-20250929",
    "max_tokens": 32,
    "messages": [{"role": "user", "content": "Reply with one word."}]
  }'
```

This is an Anthropic Messages API request. cc-lb authenticates the principal, selects an enabled compatible upstream, and forwards the request; responses may be streamed back to the client.

## Diagnose an incomplete stream

HTTP 200 means that response headers were sent; it does not prove that the response body completed. When a response ends unexpectedly, check the stream metrics in the [metrics reference](/docs/reference/metrics/) and distinguish the bounded outcomes `completed`, `upstream_error`, `proxy_error`, and `client_cancelled`.

For runtime state changes, read [runtime management](/docs/operations/runtime-management/). For routing behavior, read the [routing model](/docs/concepts/).
