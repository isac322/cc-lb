# ADR 0020: Vertex fallback locations

- Status: Accepted
- Date: 2026-12-23
- Amends: [ADR 0015](0015-vertex-ai-gemini-upstreams.md)

## Context

ADR 0015 gives each regional Vertex upstream one location. Vertex serves different models from different locations, and some models are absent from `global`. An operator who needs both had to create one upstream per location with the same credential.

The publisher model list does not settle the question. It differs by location, can name models that the location refuses, and is unavailable to API keys. The authoritative signal is Google's own refusal: HTTP `404` naming the publisher model, or a Live close with code `1008` naming it before `setupComplete`.

The location also decides where Google processes a request, so cc-lb cannot choose one the operator has not allowed.

## Decision

### Configuration

`location` stays the primary location. A regional Vertex upstream gains `fallback_locations`, an ordered list of up to eight additional locations. The list is empty by default, and cc-lb never fills it in. An empty list keeps the behavior of ADR 0015.

The list cannot repeat a location or contain the primary. Express has no location, and a custom `base_url` fixes the host, so both reject a non-empty list. Create, update, and every route that can set `base_url` enforce the same rules.

Changing only the list advances `spec_revision` but not `owner_epoch`, because provider-owned state stays in the primary location. Changing the primary still advances `owner_epoch`.

### Selection

- cc-lb tries the primary first, then the fallbacks in order. It skips a location that recently refused the model and defers one whose model list omits it. If every location has refused the model, it starts with the primary again.
- Only a refusal that names the requested publisher model moves a request. Other `404` responses and `400`, `401`, `403`, `429`, and `5xx` responses keep their existing handling.
- A location retry does not spend the upstream failover budget. If every allowed location refuses the model, the client receives the error from the first location tried.
- Signing, the request URL and body, cooldowns, cost estimates, and implicit-cache prediction use the location that serves the attempt.

### State that stays on the primary

Creating an explicit `cachedContents` resource and every request that references one use only the primary location. A Live session that resumes with a `sessionResumption` handle does too. These requests never move, even if the primary refuses the model.

### Model lists

For `vertex_credential` upstreams with fallbacks, the scheduler reads the list for each allowed location outside the request path. `GET /v1beta/models` returns their union in location order without duplicates. Vertex API keys cannot list models, so those upstreams learn only from refusals.

Refusals are kept per operation, because a location can serve a model over HTTP and refuse it over Live. A refusal removes a model from the merged list only when the location refuses the model's own metadata, or refuses both generation and Live. Otherwise one client's mistaken call would hide a working model from every client.

## Upgrade and downgrade rule

Upgrade every replica before setting `fallback_locations`. An older replica ignores the list and sends every request to the primary. It can also move the primary to a location that the list already contains. Clear the lists before a downgrade.

## Rejected alternatives

| Alternative | Reason |
|---|---|
| Try well-known locations automatically | Moves processing to a location the operator did not approve. |
| Trust the publisher model list | It includes models the location refuses, and API keys cannot read it. |
| Record a location for each cached-content binding | Needs an affinity schema change and is unsafe while replicas run mixed versions. |
| Move on `429` or `5xx` | Hides quota and availability problems and changes billing. Upstream failover already covers them. |

## Consequences

One upstream can serve models from several locations. Requests can be processed in any location on the list, and regional prices can apply. The first request for a model can take one extra attempt per location until cc-lb learns which one serves it.
