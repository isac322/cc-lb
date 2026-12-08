# ADR 0017: xAI provider

- Status: Accepted
- Date: 2026-12-04
- Amends: Provider scope and runtime-management documentation

## Context

xAI uses OpenAI-shaped Responses, Chat Completions, and Models APIs, but has separate credentials, upstream state, and endpoints. An OpenAI upstream with a custom URL would mix candidates, affinity, and reporting, and could apply Codex-only handling to xAI traffic.

Direct probes on December 3, 2026 found that a Grok CLI access token could make Responses, streaming, and Chat Completions requests on both hosts. `api.x.ai` honored `store: true` and accepted response-ID continuation, retrieval, and compaction. `cli-chat-proxy.grok.com` advertised `x-zero-data-retention: true`, forced `store: false`, and rejected those stateful operations. Both hosts accepted replay of encrypted reasoning items. The CLI proxy required `x-grok-client-version`; probes observed a `1.0.13` floor and success with `1.0.100` without other CLI identity headers.

On December 4, `wss://api.x.ai/v1/responses` accepted a Responses WebSocket upgrade and continued an earlier turn on the same socket with `store: true`. The Grok CLI subscription host rejected the upgrade with HTTP `405`.

## Decision

Add `xai` as a separate provider with `xai_api_key` and `xai_oauth` upstream kinds. Expose authenticated HTTP routes under `/xai/v1/` for Responses, compaction, Chat Completions, synchronous image generation (`/v1/images/generations`), model list/detail (`/v1/models`, `/v1/models/{id}`), and image-generation model list/detail (`/v1/image-generation-models`, `/v1/image-generation-models/{id}`). Reject `"deferred": true` image generation pre-dispatch (`400`) and keep `/v1/images/edits` and `/v1/images/{id}` unsupported (`404`). No cross-provider failover. Pin provider-owned state (`previous_response_id`, `conversation`, and external-resource single-owner accounts) to its owning upstream. Preserve client bodies and relay upstream rejections without stripping state fields. Reuse OpenAI response shapes without applying OpenAI-specific signing or subscription behavior.

Default API keys to `https://api.x.ai/` and OAuth to `https://cli-chat-proxy.grok.com/`, the Grok CLI subscription inference host. Operators can override OAuth `base_url` to `https://api.x.ai/` (or `*.api.x.ai`) when the account has access and needs server-side state, external resources, WebSockets, or image generation. OAuth adds `x-grok-client-version: 1.0.100` only when the client omitted it, and relays `426` unchanged.

Expose authenticated Responses WebSocket upgrades at `GET /xai/v1/responses` for `api.x.ai`, not the Grok subscription host. Each connection sends turns serially and stays pinned to its first connected upstream. HTTP and WebSocket continuations share xAI response ownership.

## Consequences

The OAuth default cannot store or retrieve responses, continue by `previous_response_id`, compact stored state, use account-owned external resources (`collections_search`/`collection_ids`, `attachment_search`, typed `input_file`/`file_id`), or serve `/v1/images/generations` and `/v1/image-generation-models`. Clients can carry encrypted reasoning items themselves, and stateless built-in tools (`web_search`, `x_search`, `code_execution`, `mcp`) with `store: false` retain soft session affinity and normal failover. Requests referencing external resources without a prior `previous_response_id` binding enforce a pre-availability `single_owner` check across host-eligible upstreams (`1` owner pins with failover disabled, `>1` returns `409 Conflict`, `0` returns `503`). The public API host supports stateful continuation and compaction; cc-lb does not expose response retrieval on either host.

[unverified] Acceptance of the same token on both hosts does not identify the billing pool. The CLI host is the documented target for signed-in CLI inference; this decision does not guarantee that it charges a subscription allowance or that `api.x.ai` charges API credits for the same token. Originally cc-lb recorded xAI token usage as `Unpriced` and disabled background subscription features for both kinds; pricing was later enabled so both `xai_api_key` and `xai_oauth` compute API-equivalent virtual cost via the LiteLLM `xai/*` catalog (with `usage.cost_in_usd_ticks` total-only fallback on catalog miss, and `usage.cost_in_usd_ticks`-only billing when server-side tools execute or for synchronous image generation, failing closed when ticks are absent) while background subscription warm-up/keepalive remain disabled.

Unscoped `/v1/responses` and its WebSocket upgrade stay OpenAI-only. A model- and affinity-aware unscoped provider resolver is deferred.
