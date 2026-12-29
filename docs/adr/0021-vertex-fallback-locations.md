# ADR 0021: Vertex fallback locations

- Status: Accepted
- Date: 2026-12-23
- Amends: [ADR 0015](0015-vertex-ai-gemini-upstreams.md)

## Context

ADR 0015 gives each regional Vertex upstream one location. Vertex serves different models from different locations, and some models are absent from `global`. An operator who needs both had to create one upstream per location with the same credential.

The publisher model list does not settle the question. It differs by location, can name models that the location refuses, and is unavailable to API keys. The authoritative signal is Google's own refusal: HTTP `404` naming the publisher model, or a Live close with code `1008` naming it before `setupComplete`.

The location also decides where Google processes a request, so cc-lb must not leave a location that the operator picked on purpose. `global` is not such a pick: Google already decides where those requests run.

## Decision

### Configuration

`location` stays the primary location. A regional Vertex upstream gains `fallback_locations`, an ordered list of up to eight additional locations. The list is empty by default. With an empty list, a `global` upstream also allows the multi-regions `us` and then `eu`, so it serves models that `global` lacks without any setup. Every other location stays the only one, as in ADR 0015. A configured list replaces the automatic one. To keep requests in one area, set `location` to `us`, `eu` or a region.

cc-lb adds nothing to a `global` upstream with a custom `base_url`, because that host serves one location.

An upstream on the automatic list always tries `global` first and leaves it only after Google refuses the model there. A model list that omits the model is not enough, because lists can be incomplete and a regional price or quota may differ. A rate limit on `global` is not enough either. After the refusal, cc-lb tries `us` before `eu`, unless only `eu` lists the model.

The list cannot repeat a location or contain the primary. Express has no location, and a custom `base_url` fixes the host, so both reject a non-empty list. Create, update, and every route that can set `base_url` enforce the same rules.

Changing only the list advances `spec_revision` but not `owner_epoch`, because no existing owner changes identity. Changing the primary still advances `owner_epoch`.

### Selection

- cc-lb tries the primary first, then the fallbacks in order. It skips a location that recently refused the model and defers one whose model list omits it. If every location has refused the model, it starts with the primary again.
- Only a refusal that names the requested publisher model moves a request. Other `404` responses and `400`, `401`, `403`, `429`, and `5xx` responses keep their existing handling.
- A location retry does not spend the upstream failover budget. If every allowed location refuses the model, the client receives the error from the first location tried.
- Signing, the request URL and body, cooldowns, cost estimates, and implicit-cache prediction use the location that serves the attempt.

### Provider-owned state

Creating an explicit `cachedContents` resource and every request that references one use only the primary location. These requests never move, even if the primary refuses the model.

A Live session can start in any allowed location, and its resumption handles work only there. When a setup asks for session resumption, cc-lb binds each handle in a provider frame to the principal, upstream, owner epoch, and location before it delivers the frame. The binding is an upstream-affinity row that expires after 25 hours. It stores a SHA-256 digest of the location and the handle, not the handle. A resume looks up one digest per allowed location, and the one that matches names the location. This also covers Gemini API-key upstreams, which have no location.

- A bound handle uses its upstream and location only. If the owner is unavailable or its identity changed, the session ends with `409 upstream_affinity_unavailable`.
- A handle without a binding, such as one issued before the upgrade, follows normal selection and can move when a location refuses the model. A location that refuses the model cannot have issued the handle.
- If cc-lb cannot store a binding, it ends the session with a `503` error and does not deliver the handle.
- cc-lb also binds the handle without its location, in the same write. If the issuing location is no longer configured, that binding still shows that cc-lb issued the handle, and the session ends with `409` instead of starting elsewhere.

### Model lists

For `vertex_credential` upstreams with more than one allowed location, the scheduler reads the list for each allowed location outside the request path. `GET /v1beta/models` returns their union in location order without duplicates. Vertex API keys cannot list models, so those upstreams learn only from refusals.

Refusals are kept per operation, because a location can serve a model over HTTP and refuse it over Live. A refusal removes a model from the merged list only when the location refuses the model's own metadata, or refuses both generation and Live. Otherwise one client's mistaken call would hide a working model from every client.

## Upgrade and downgrade rule

During a rolling upgrade, an older replica still sends every request of a `global` upstream to `global`. It cannot resume a Live session that a newer replica started in `us` or `eu`, or continue a model-list page from it. The client has to start again.

Upgrade every replica before setting `fallback_locations`. An older replica ignores the list and sends every request to the primary. It can also move the primary to a location that the list already contains. A downgrade means restoring the pre-upgrade backup. Handles that an older replica delivers have no binding.

## Rejected alternatives

| Alternative | Reason |
|---|---|
| Require a list for `global` too | Models that `global` lacks fail until each operator finds the cause and configures it. |
| Leave `us`, `eu` or a region automatically | Moves processing out of the area that the operator chose. |
| Add single regions to the automatic list | Their model lists name many models that Google then refuses, and the multi-regions cover the models `global` lacks. |
| Trust the publisher model list | It includes models the location refuses, and API keys cannot read it. |
| Record a location for each cached-content binding | Needs an affinity schema change and is unsafe while replicas run mixed versions. |
| Pin every resumed Live session to the primary | A session that started in a fallback location could never resume. |
| Move on `429` or `5xx` | Hides quota and availability problems and changes billing. Upstream failover already covers them. |

## Consequences

One upstream can serve models from several locations. Requests can be processed in any location on the list, and regional prices can apply. The first request for a model can take one extra attempt per location until cc-lb learns which one serves it.
