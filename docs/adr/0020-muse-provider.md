# ADR 0020: Muse provider

- Status: Accepted
- Date: 2026-12-22
- Related: [ADR 0008](0008-use-it-or-lose-it-subscription-quota-urgency.md) (subscription quota routing), [ADR 0017](0017-xai-provider.md) (xAI provider), [ADR 0019](0019-upstream-workload-identity-federation.md) (upstream workload identity)

## Context

Meta serves its Muse models through the Meta Model API at `https://api.meta.ai`. One host accepts OpenAI-shaped Responses, Chat Completions, images, videos, files and containers, Anthropic-shaped Messages, and Muse-only voice, transcription and 3D operations. An OpenAI or Anthropic upstream with a custom URL would mix candidates, affinity, pricing and reports across providers, and could serve only one of the two wire formats.

Meta sells access in two ways:

- A pay-as-you-go API key. Any client may use it.
- A Muse Code subscription. Meta's documentation says its credential ["is for use with Muse Code only"](https://dev.meta.ai/docs/muse-code/subscriptions#about) and that a subscription ["works only through the Muse Code CLI"](https://dev.meta.ai/docs/muse-code/subscriptions). Meta rejects some requests from other clients with HTTP `403`, type `permission_error`, code `client_attestation_denied`.

### Live observations

We observed these facts against Meta's servers on December 22, 2026, with one Muse Code subscription account.

| Subject | Observation |
| --- | --- |
| Device token response | A real account received only `access_token` and `token_type`. There was no expiry and no refresh token. |
| Key exchange | `POST https://api.meta.ai/muse-code/key` with the OAuth token returned an API key, `base_url`, account name and email, subscription state, tier, and usage for a 300-minute window and a weekly window. |
| Repeated exchange | The exchange is idempotent. It returned the same key each time. |
| Device calls | Meta redirects a device request that has no `User-Agent`. |
| Refresh | No refresh endpoint was found. A refresh grant with an invalid token returned `404` on the endpoints we tried. |
| Completed video | `usage` contained `output_video_seconds`, `input_video_seconds` and `input_images`. `seconds` was a string, and `data.url` could be `null`. |
| Video content | The content route returned `200` with a `video/mp4` body, without a redirect. |
| 3D | `GET /v1/3d` and `GET /v1/3d/{id}` exist. `GET /v1/3d/generation/{id}` does not. An artifact downloads from `GET /v1/3d/{id}/artifacts/{artifact_id}/content`. |
| Messages `max_tokens` | Meta rejects a value below 16, although its documentation gives a minimum of 1. |

The unmodified Muse Code 1.5.1 client uses Responses for inference, sends the exchanged key as the bearer, and requests `/muse-code/models` at the origin root even when its base URL has a path prefix.

### Live verification through cc-lb

On the same day we sent requests to Meta through cc-lb with that account. We used it as a `muse_oauth` upstream with genuine Muse Code 1.5.1, and pasted its exchanged key into a `muse_api_key` upstream for other clients. We had no pay-as-you-go key.

| Credential | Worked |
| --- | --- |
| Exchanged key as `muse_api_key` | Models, status and `/muse-code/models`; Responses (body, stream, `previous_response_id`, get, delete, `input_tokens`); `count_tokens`; image generation and multipart edit; files; code interpreter and container files; transcription over HTTP (JSON, text, SSE) and WebSocket; web search; video create, poll and download; 3D list |
| `muse_oauth` with Muse Code | A multi-turn tool loop that fixed and ran code; web search through `/muse-code/search`; image generation; 3D generation and artifact download; prompt-cache reads; quota updates from `response.subscription_usage`; preference for the subscription over the key |

cc-lb recorded the cost of a 4-second video once, at $0.32. Device sign-in, reconnect with the same account, cancel and `auth.json` import also worked.

Meta refused these operations for the exchanged key, and gave the same answer when we called it directly:

| Operation | Meta's answer |
| --- | --- |
| Messages and Chat Completions generation | `403 client_attestation_denied` |
| Background Responses | `400` |
| Realtime voice | Close `1011`, "Authentication is temporarily unavailable" |
| SAM segmentation | `429` |

Only tests against a fake upstream cover these four. Meta also answers `403` when a client other than Muse Code calls `/muse-code/search`.

## Decision

### Provider and credentials

Add `muse` as a separate provider with two upstream kinds, `muse_api_key` and `muse_oauth`. Both default to `https://api.meta.ai/`. Expose authenticated routes under `/muse/v1/`. Unscoped `/v1/*` routes keep their existing providers, and cc-lb never fails over between Muse and another provider.

Muse Code drops the path prefix for its own endpoints, so cc-lb also accepts `GET /muse-code/models`, `POST /muse-code/search` and `POST /muse-code/browser_open` at the origin root. These routes require proxy authentication like every other Muse route. cc-lb does not expose `/muse-code/key` or `/muse-code/logout`; the client sends those to Meta directly.

### Subscriptions serve only Muse Code

A Muse Code subscription is for the Muse Code client only. Every other client needs a pay-as-you-go key in a `muse_api_key` upstream.

- `muse_oauth` is a candidate only when the request's `x-client-id` starts with `tbh:` and its `user-agent` starts with `muse-`. This filter keeps ordinary clients off subscriptions. It does not prove that a client is genuine.
- If only `muse_oauth` upstreams could serve a request from another client, cc-lb returns `403` with type `permission_error` and code `muse_subscription_requires_muse_code` without contacting Meta. The message tells the operator to add a pay-as-you-go API-key upstream. No setting overrides this rule.
- cc-lb forwards client identity and session headers exactly as received: `user-agent`, `x-client-id`, `x-tbh-*`, `x-meta-ai-gateway-session-id`, `traceparent`, `x-fb-routing-control` and `x-api-version`. It never creates, changes or fills in one of them. ADR 0017's `x-grok-client-version` default has no Muse counterpart.
- `client_attestation_denied` goes back to the client unchanged. cc-lb does not retry it, fail over, open a circuit, or mark the credential as rejected.
- cc-lb sends no Muse inference of its own, except the opt-in warm-up of a subscription (amended December 26, 2026). A warm-up identifies itself as cc-lb and never as Muse Code.

The key exchange returns an API key that a user could also paste into a `muse_api_key` upstream. cc-lb cannot recognize such a key from its format. Meta accepts some operations with such a key from any client and refuses others. cc-lb forwards requests, relays Meta's decision, and shows `subscription_only` in the key's access state after it observes an attestation refusal.

The operator remains responsible for Meta's terms. Meta's documentation does not say whether a genuine Muse Code client may use a subscription that belongs to another account in a pool.

### Sign-in and key exchange

Sign-in uses the OAuth device flow at `auth.meta.com`. cc-lb then exchanges the OAuth token for a Muse Code key. The OAuth token authenticates only the exchange, and the exchanged key authenticates only proxied requests. cc-lb identifies itself as `cc-lb/<version>` in the `User-Agent` of the device calls and the exchange.

cc-lb stores a missing expiry as unknown and does not treat it as expired. It does not call a refresh endpoint. After an inference `401`, it repeats the exchange once under the existing refresh lease and generation fence, then retries the request once with the returned key. If the exchange or the retry returns `401`, the upstream needs a reconnect. A `base_url` outside `https://*.meta.ai` rejects the exchange. Renewal, reconnect and import also fail, and keep the stored key, when Meta moves the key to an origin other than the one the upstream sends requests to; an operator must change the destination first. A destination that the operator already set to another host is left alone. Reconnect requires the same account email, compared without case, and fails if either email is unknown.

Import accepts a cc-lb token bundle or Muse Code's `auth.json` when it contains an OAuth token. An `auth.json` that contains only an API key is rejected with advice to use `muse_api_key`.

### Endpoint support

"Muse Code" means the subscription can serve the route only for a Muse Code request. Eligibility in cc-lb does not promise that Meta accepts the operation on every plan or key.

| Operation under `/muse/v1` | `muse_api_key` | `muse_oauth` |
| --- | --- | --- |
| `POST /messages`, `/messages/count_tokens` | Yes | Muse Code |
| `POST /responses`, `/responses/input_tokens` | Yes | Muse Code |
| `GET`, `DELETE /responses/{id}`; `POST /responses/{id}/cancel` | Owner | Owner, Muse Code |
| `POST /chat/completions` | Yes | Muse Code |
| `POST /images/generations`, `/images/edits` | Yes | Muse Code |
| `POST`, `GET /videos`; `GET /videos/{id}`, `/videos/{id}/content` | Yes; owner by ID | Muse Code; owner by ID |
| `POST`, `GET /files`; `GET`, `DELETE /files/{id}`; `GET /files/{id}/content` | Yes; owner by ID | Muse Code; owner by ID |
| `GET /containers`, `/containers/{id}` and the container file routes | Owner | Owner, Muse Code |
| `GET /models`, `/models/{id}`, `/status` | Yes | Muse Code |
| `POST /asr/transcribe`; WebSocket `/asr/realtime`, `/voice/realtime` | Yes | Muse Code |
| `POST /3d/generation`; `GET /3d`, `/3d/{id}`, `/3d/{id}/artifacts/{artifact_id}/content` | Forwarded; Meta documents 3D as subscription-only | Muse Code |
| `GET /muse-code/models` | Yes | Muse Code |
| `POST /muse-code/search`, `/muse-code/browser_open` | Forwarded; Meta refuses search from other clients | Muse Code |

### State ownership

Responses, files, containers, videos and 3D jobs belong to the account that created them. Replacing an API key with a different key, or changing the destination, ends the ownership of earlier IDs, because cc-lb cannot prove that the account is the same. Renewal and a verified same-account reconnect or import keep it. cc-lb binds each new ID to its principal and upstream, disables failover for requests that reference it, and rejects an ID the caller does not own before dispatch: `404` when the ID is in the path, `409` when it is in the body. References that belong to different upstreams also return `409`. Token-count requests follow the same rule. It also covers an `item_reference` in Responses input, so cc-lb records the output items of stored responses.

Meta's list routes return everything in the account. cc-lb removes entries that the calling principal does not own and does not reveal another principal's ID through a pagination cursor. File and container lists continue from the last ID on the page. When the caller owns nothing on a page, cc-lb reads up to 10 further pages of the largest size and returns the first one that contains the caller's entries. If it finds none and the list continues, it returns `409`. It rejects a list request when more than one upstream could answer.

Video bindings last 30 days after completion and container bindings last 12 hours. File bindings follow `expires_after` or do not expire. A 3D binding stays until Meta reports that the job is gone.

### WebSockets

Meta reads the credential from the first JSON frame. The client authenticates to cc-lb with HTTP headers. cc-lb then removes the entire `authorization` object from the first frame before plugins or logs can see it, and adds the upstream credential immediately before writing to Meta. The first frame must arrive within 10 seconds for transcription and 30 seconds for voice. A later text frame that contains `authorization` closes the connection with code `1008`. A connection keeps one upstream and never fails over.

### Usage and cost

Text models use the catalog's `meta/<model>` rates. Images, video, transcription, realtime voice, segmentation and web search use Meta's published unit prices. Subscription requests show an API-equivalent cost, as they do for other providers; this is not a charge.

Videos and background Responses finish after the create request. cc-lb records no cost at creation. The first request that observes the final usage, including the creating stream, records it once and attributes it to the principal that created the job. See the [consistency contract](../consistency-contract.md#asynchronous-muse-jobs).

cc-lb leaves cost unknown when Meta reports too little to calculate it:

- Plain-text transcription has no duration.
- Realtime voice that delegates to another model can add charges that the session does not report.
- `muse-ember-1.0` changes the rate for the whole request above 200,000 input tokens. A continuation can cross that limit through stored history that its usage does not show.
- Meta has not published a code-interpreter price for use after January 15, 2027, 23:59 UTC.

### Quota and routing

The exchange endpoint also reports plan and usage, so cc-lb polls it on the OAuth usage schedule. The windows are `muse_5h` and `muse_7d`. A `response.subscription_usage` event also updates them and reaches the client unchanged. When either window reaches 100%, new work avoids that subscription until the window resets. Requests for state the account owns stay with it. An inactive subscription gets no subscription preference.

## What cc-lb does not offer

| Feature | Reason |
| --- | --- |
| Cache keepalive, and warm-up of a Muse API key | Both require cc-lb to create inference, which a Muse API key bills. Subscription warm-up exists but is off by default, because Meta limits the credential to Muse Code. |
| Subscription use from other clients | Meta limits the credential to Muse Code. |
| Legacy `/v1/complete` | Meta has no equivalent. |
| Responses WebSocket and `/v1/responses/compact` | Meta has no equivalent. Both return `404`. |
| Workspaces and organization usage reports | Meta documents no API for them. |
| Workload identity federation | Meta documents no token exchange for workload identities. |
| Limit-reset coupons and extra usage | Meta reports no such inventory. |

Preflight and recheck call `GET /v1/models` and `POST /v1/messages/count_tokens`. Neither creates inference.

Recovery from a billing stop creates no inference either, because a subscription key pasted as an API key is not recognizable by its format. A Meta `402` stops the `muse_api_key` upstream. When a check is due, a worker sends only `GET /v1/models`. A valid list lifts the stop, and the next client request is the real trial. Another `402` restores the stop and continues the schedule of about 5 minutes, 30 minutes, 2 hours and 6 hours. The schedule starts over after 6 hours without a new stop, a key or destination change, or an operator recheck. The cost of this choice is that a client request can receive the `402` that a billable probe would have absorbed.

## Unverified

- How any operation behaves with a pay-as-you-go key. This includes the four that Meta refused for the subscription key: Messages and Chat Completions generation, background Responses, realtime voice and SAM segmentation.
- What Meta's attestation checks.
- Whether Meta accepts `/muse-code/browser_open` through cc-lb.
- Whether cached tokens in Messages usage are part of `input_tokens`. Meta's pricing page describes cached input as a discounted part of input, so cc-lb treats them that way. If the cached count exceeds `input_tokens`, cc-lb treats the two counts as separate.
- How Meta reports an exhausted subscription window on an inference request.
- Whether Meta sends `response.subscription_usage` in every subscription stream.
- How long the OAuth token and the exchanged key remain valid.
- How [Contributor mode](https://dev.meta.ai/docs/muse-code/subscriptions#contributor-mode) applies when a Muse Code client and the pooled subscription belong to different accounts.

## Consequences

Operators can pool Muse API keys for any client and Muse Code subscriptions for Muse Code. A deployment that has only subscriptions cannot serve SDKs, Claude Code, Codex or other clients on Muse models.

A Muse Code release that changes its `x-client-id` or `user-agent` prefix makes subscriptions ineligible until cc-lb follows. Requests then use an API-key upstream or receive the local `403`.

An unpolled video or background Response has no recorded cost. Limits still count it: the creating key keeps the estimate made at admission, and a later read adds nothing to the reader's limits. The estimate is not corrected when the job finishes, except when the creating request itself delivers the final usage. A creation that Meta rejects is refunded. So is one whose own response reports that the job failed or was cancelled, even with usage: every HTTP provider in cc-lb refunds a response that ends that way. The request log still shows the reported usage.

A video estimate uses the requested duration, or 30 seconds without one. A background Response is charged by its estimate alone, so cc-lb rejects one that its key's limits cannot bound:

- Under a total-token, output-token or cost limit it needs `max_output_tokens`.
- Input that the body shows in full is charged at an upper bound: one token per byte of the body, 73,800 tokens per image in place of its bytes, and the 110 tokens of formatting that Meta adds to a request. Meta publishes no maximum per image or for formatting, so those two figures are assumptions: the first is a ceiling cc-lb already uses, the second comes from an example in Meta's media guide. The charge never exceeds the context window of 1,048,576 tokens.
- Stored history, stored items, replayed items whose content Meta may add to, and files, audio or video in any form, inline included, count as that full window, because their bytes do not bound their tokens. A key whose token or cost limit is smaller than that cannot create such a job.
- Tools that Meta runs, such as `web_search`, are rejected under a cost limit. Under an input-token or total-token limit they need `max_tool_calls`, and each allowed call adds another context window. `tool_search` counts as such a tool unless it sets `"execution": "client"`, as does any tool type cc-lb does not know. A `namespace` is judged by the tools in it.

Keys without token or cost limits are not affected, and foreground requests keep their existing estimates because their measured usage replaces them.
