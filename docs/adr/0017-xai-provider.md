# ADR 0017: xAI provider

- Status: Accepted
- Date: 2026-12-04
- Amends: Provider scope and runtime-management documentation

## Context

xAI uses OpenAI-shaped Responses, Chat Completions, and Models APIs, but has separate credentials, upstream state, and endpoints. An OpenAI upstream with a custom URL would mix candidates, affinity, and reporting, and could apply Codex-only handling to xAI traffic.

Direct probes on December 3, 2026 found that a Grok CLI access token could make Responses, streaming, and Chat Completions requests on both hosts. `api.x.ai` honored `store: true` and accepted response-ID continuation, retrieval, and compaction. `cli-chat-proxy.grok.com` advertised `x-zero-data-retention: true`, forced `store: false`, and rejected those stateful operations. Both hosts accepted replay of encrypted reasoning items. The CLI proxy required `x-grok-client-version`; probes observed a `1.0.13` floor and success with `1.0.100` without other CLI identity headers.

On December 4, `wss://api.x.ai/v1/responses` accepted a Responses WebSocket upgrade and continued an earlier turn on the same socket with `store: true`. The Grok CLI subscription host rejected the upgrade with HTTP `405`.

## Decision

Add `xai` as a separate provider with `xai_api_key` and `xai_oauth` upstream kinds. Expose authenticated HTTP routes under `/xai/v1/` for Responses (`/v1/responses`), compaction (`/v1/responses/compact`), Chat Completions (`/v1/chat/completions`), synchronous image generation and edits (`/v1/images/generations`, `/v1/images/edits`), TTS audio (`/v1/tts`), video generation and status (`/v1/videos/generations`, `/v1/videos/{id}`), model list/detail (`/v1/models`, `/v1/models/{id}`), and image-generation model list/detail (`/v1/image-generation-models`, `/v1/image-generation-models/{id}`). Reject `"deferred": true` image generation pre-dispatch (`400`) and keep `/v1/images/{id}` unsupported (`404`). No cross-provider failover. Pin provider-owned state (`previous_response_id`, `conversation`, video jobs, and external-resource single-owner accounts) to its owning upstream. Preserve client bodies and relay upstream rejections without stripping state fields. Reuse OpenAI response shapes without applying OpenAI-specific signing or subscription behavior.

Default API keys to `https://api.x.ai/` and OAuth to `https://cli-chat-proxy.grok.com/`, the Grok CLI subscription inference host. Operators can override OAuth `base_url` to `https://api.x.ai/` (or `*.api.x.ai`) when needed. For operations that `cli-chat-proxy.grok.com` does not serve — `/v1/responses/compact`, Responses WebSocket upgrades (`GET /xai/v1/responses`), `/v1/tts` (TTS), `/v1/image-generation-models`, and `store: true` / `previous_response_id` continuation — `XaiOauth` routes automatically to `api.x.ai` without requiring a manual `base_url` override. Synchronous `/v1/images/generations`, `/v1/images/edits`, `/v1/videos/generations`, and `/v1/videos/{id}` remain supported on `cli-chat-proxy.grok.com` as well as `api.x.ai`. OAuth adds `x-grok-client-version: 1.0.100` only when the client omitted it, and relays `426` unchanged.

Expose authenticated Responses WebSocket upgrades at `GET /xai/v1/responses` routed via `api.x.ai`, not the Grok CLI host. Each connection sends turns serially and stays pinned to its first connected upstream. HTTP and WebSocket continuations share xAI response ownership.

## Consequences

With automatic `XaiOauth` -> `api.x.ai` routing, compaction, Responses WebSockets, TTS, `/v1/image-generation-models`, and `store: true` / `previous_response_id` work seamlessly across `xai_api_key` and `xai_oauth` upstreams, while synchronous `/v1/images/generations`, `/v1/images/edits`, `/v1/videos/generations`, and `/v1/videos/{id}` also execute on `cli-chat-proxy.grok.com`. Clients can carry encrypted reasoning items themselves, and stateless built-in tools (`web_search`, `x_search`, `code_execution`, `mcp`) with `store: false` retain soft session affinity and normal failover. Account-owned `external_resource_ref` requests (`collections_search`/`collection_ids`, `attachment_search`, typed `input_file`/`file_id`) without a prior `previous_response_id` binding remain restricted to `api.x.ai`-configured single-owner upstreams (`1` owner pins with failover disabled, `>1` returns `409 Conflict`, `0` returns `503`). cc-lb does not expose response retrieval on either host.

For `POST /xai/v1/responses` with `store: false`, the Grok CLI endpoint accepts encrypted reasoning and function results from a different subscription. When the owner exhausts its quota or returns a rate or spending limit before streaming, cc-lb retries the original body on an eligible OAuth subscription at the same CLI endpoint. It keeps each item bound to its original account and prefers the last item’s owner on later turns. Stored state, external resources, compaction, unknown ownership, API keys, custom endpoints, and WebSockets do not qualify for this replay.

[unverified] Acceptance of the same token on both hosts does not identify the billing pool. The CLI host is the documented target for signed-in CLI inference; this decision does not guarantee that it charges a subscription allowance or that `api.x.ai` charges API credits for the same token. Originally cc-lb recorded xAI token usage as `Unpriced` and disabled background subscription features for both kinds; pricing was later enabled so both `xai_api_key` and `xai_oauth` compute API-equivalent virtual cost via the LiteLLM `xai/*` catalog (with `usage.cost_in_usd_ticks` total-only fallback on catalog miss, and `usage.cost_in_usd_ticks`-only billing when server-side tools execute or for synchronous image generation, failing closed when ticks are absent) while background subscription warm-up/keepalive remain disabled.

Unscoped `/v1/responses` and its WebSocket upgrade stay OpenAI-only. A model- and affinity-aware unscoped provider resolver is deferred.
