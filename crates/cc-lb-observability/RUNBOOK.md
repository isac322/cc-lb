# cc-lb Observability Runbook

This document describes the metrics and troubleshooting procedures for observability in `cc-lb`, including the prompt cache shadow system and the subscription-preference routing pipeline.

## Metric: cc_lb_cache_hit_total

- **Type**: Counter
- **Labels**: `upstream`, `model`
- **Label Cardinality Bounds**: Low, typically under 50. It's bounded by the number of configured upstreams multiplied by the number of active models.

### Interpretation

This metric counts the total number of cache hit responses.
High values are expected and indicate successful prompt cache hits, which reduces latency and cost.
Low values or a sudden drop in the rate of hits might indicate cache invalidation, upstream changes, or configuration issues.

### Typical PromQL Query

```promql
sum(rate(cc_lb_cache_hit_total[5m])) by (upstream, model)
```

### Suggested Alerting Threshold

Consider alerting if the cache hit ratio drops below 10% for over 15 minutes when total request volume is high.
The hit ratio is calculated by dividing hits by the sum of hits and misses.

```promql
sum(rate(cc_lb_cache_hit_total[5m])) / (sum(rate(cc_lb_cache_hit_total[5m])) + sum(rate(cc_lb_cache_miss_total[5m]))) < 0.10
```

## Metric: cc_lb_cache_miss_total

- **Type**: Counter
- **Labels**: `upstream`, `model`
- **Label Cardinality Bounds**: Low, typically under 50. It's bounded by the number of configured upstreams multiplied by the number of active models.

### Interpretation

This metric counts the total number of cache miss responses.
High values indicate that requests are not hitting the cache, which could be normal for dynamic or unique prompts.
A sudden spike in misses relative to hits indicates that the cache is not being populated or is being bypassed.

### Typical PromQL Query

```promql
sum(rate(cc_lb_cache_miss_total[5m])) by (upstream, model)
```

### Suggested Alerting Threshold

Consider alerting if the miss rate is significantly higher than the hit rate for a sustained period.
This suggests that the cache is not being used effectively.

```promql
sum(rate(cc_lb_cache_miss_total[5m])) > 10 * sum(rate(cc_lb_cache_hit_total[5m]))
```

## Metric: cc_lb_cache_prediction_total

- **Type**: Counter
- **Labels**: `outcome`
- **Label Cardinality Bounds**: Exactly four fixed series: `predicted_hit_actual_hit`, `unpredicted_hit`, `predicted_miss_actual_miss`, and `predicted_hit_actual_miss`.

### Interpretation

This request-level counter compares the latest successful route prediction with the final observed provider result. It is emitted only when the client status is 200, cache breakpoints are present, and usage is observed.

A positive prediction is `predicted_cache_read_tokens=Some(n)` where `n > 0`. `Some(0)` and `None` are grouped as no positive prediction; `None` means prediction metadata was unavailable, not that the router explicitly predicted a miss. An actual hit has final `cache_read_input_tokens > 0`; cache creation without a cache read is an actual miss.

- `predicted_hit_actual_hit`: positive prediction and actual hit.
- `unpredicted_hit`: no positive prediction and actual hit.
- `predicted_miss_actual_miss`: no positive prediction and actual miss.
- `predicted_hit_actual_miss`: positive prediction and actual miss.

The metric measures binary request-level comparison, not token-estimation accuracy or miss-reason attribution. Dropped lifecycle events or evicted partials can omit samples or leave prediction context incomplete; this is best-effort telemetry, not exact accounting.

### Typical PromQL Query

```promql
sum(rate(cc_lb_cache_prediction_total{outcome="unpredicted_hit"}[5m]))
/
(
  sum(rate(cc_lb_cache_prediction_total{outcome="predicted_hit_actual_hit"}[5m]))
  + sum(rate(cc_lb_cache_prediction_total{outcome="unpredicted_hit"}[5m]))
)
```

This is the share of actual hits with no positive prediction. It is undefined when there are no actual hits.

## Metric: cc_lb_cache_observation_dropped_total

- **Type**: Counter
- **Labels**: `reason`
- **Label Cardinality Bounds**: Very low, bounded by `queue_full`, `channel_closed`, and `below_threshold`.

### Interpretation

This metric tracks prompt-cache observations that were dropped before being written to the store.
High values indicate that observations are being discarded.
Spikes in `queue_full` indicate that the background writer queue is overwhelmed.
`channel_closed` means the background writer is no longer accepting observations.
When `below_threshold` rises, many requests do not meet the minimum token threshold for caching.

### Typical PromQL Query

```promql
sum(rate(cc_lb_cache_observation_dropped_total[5m])) by (reason)
```

### Suggested Alerting Threshold

Consider alerting if the rate of dropped observations due to `queue_full` is greater than 5 per second for over 5 minutes.
This indicates that the background worker is bottlenecked.

```promql
sum(rate(cc_lb_cache_observation_dropped_total{reason="queue_full"}[5m])) > 5
```

## Metric: cc_lb_cache_observation_read_failed_total

- **Type**: Counter
- **Labels**: None

### Interpretation

Counts failed shared-store lookups during routing. These failures leave cache
affinity unknown; they do not mark the provider response as a cache miss or fail
the client request. Inspect the `proxy.prompt_cache_observation_lookup` child
span and database availability when this counter rises.

### Typical PromQL Query

```promql
rate(cc_lb_cache_observation_read_failed_total[5m])
```

## Metric: cc_lb_cache_observation_write_failed_total

- **Type**: Counter
- **Labels**: `store`
- **Label Cardinality Bounds**: Very low, bounded by the 2 store kinds: `sqlite` and `postgres`.

### Interpretation

This metric tracks failures when writing prompt-cache observations to the persistent store.
Any value above 0 indicates a write failure, which means cache observations are being lost.
High values indicate persistent database issues, such as disk full for `sqlite` or connection/permission issues for `postgres`.

### Typical PromQL Query

```promql
sum(rate(cc_lb_cache_observation_write_failed_total[5m])) by (store)
```

### Suggested Alerting Threshold

Consider alerting immediately if any write failures are detected.
This indicates a critical storage issue.

```promql
sum(rate(cc_lb_cache_observation_write_failed_total[1m])) > 0
```

## Metric: cc_lb_routing_tier_selections_total

- **Type**: Counter
- **Labels**: `tier`, `upstream`, `principal_id`
- **Label Cardinality Bounds**: Bounded by `4 tiers × configured upstreams × active principals`. Typical live estimate ~16k series at 20 upstreams × 200 principals; comfortably within Prometheus safe bounds.

### Interpretation

This metric counts routing decisions won by each upstream in each subscription-preference tier, per principal. It surfaces which tier the cost-first within-tier selection actually placed candidates in, and which upstream captured the pick. A request that fails over to another upstream counts one decision per routed upstream.

- `tier` ∈ `{known_base, partial_base, overage, unknown_probe}` from the `SubscriptionTier` enum.
- `upstream` matches the upstream name (same convention as `cc_lb_cache_hit_total`, `cc_lb_requests_completed_total`, and `cc_lb_stream_terminations_total`), NOT the UUID.
- `principal_id` is the UUID string (same convention as `cclb_api_key_requests_total`).

Bookkeeping counter `cc_lb_lifecycle_routing_tier_events_total{outcome=emitted|missing_principal_id|orphan_ttl_evicted|cap_evicted}` tracks subscriber-side health without contaminating the main tier signal.

### Typical PromQL Query

Per-tier share by upstream:

```promql
sum by (tier, upstream) (rate(cc_lb_routing_tier_selections_total[15m]))
/ ignoring(upstream) group_left
sum by (tier) (rate(cc_lb_routing_tier_selections_total[15m]))
```

### Suggested Alerting Threshold

An alert `RoutingUpstreamFunneling` in `deploy/alerts/routing-anomaly.yml` fires when any single upstream captures more than 70% of decisions within a tier over 15 minutes, sustained for 10 minutes, guarded by a low-volume floor (`> 2` req/s per tier). This detects unexpected concentration of the cost-first within-tier selection.

```promql
(
  sum by (tier, upstream) (rate(cc_lb_routing_tier_selections_total[15m]))
  / ignoring(upstream) group_left
  sum by (tier) (rate(cc_lb_routing_tier_selections_total[15m]))
) > 0.7
and on(tier) (
  sum by (tier) (rate(cc_lb_routing_tier_selections_total[15m])) > 2
)
```

### Response Playbook

When `RoutingUpstreamFunneling` fires:

1. Query `sum by (tier, upstream) (rate(cc_lb_routing_tier_selections_total[15m]))` in Prometheus to confirm the funneling upstream and the tier.
2. Compare against the approved baseline distribution for the deployment. Deviation from that shape is the signal; do not use private operator or account names in the runbook.
3. Query `/admin/v1/subscription-quotas/latest` for the tier's upstreams; look for stale, zero-remaining, or `disabled_reason`-set windows that could distort the urgency computation.
4. Inspect the captured `SubscriptionPreferenceTrace` on `RoutingTrace.stages[..]` via `GET /admin/v1/events/detail?id=<request_id>` (or the Logs detail view in Admin Web). The `candidate_assessments[].quota_urgency` and `estimated_input_cost_micros` numbers show WHY cost-first selected that upstream (cheapest near-cost tier, urgency tiebreak).
5. Common causes: (a) a single upstream is the only one with fresh quota snapshots and everyone else is stale, (b) a plan-capacity change made one upstream saturate the cap while others fell below, (c) the collector stopped ingesting subscription-quota headers from N-1 of the N upstreams.

False positives: sustained low traffic that clears the `> 2 req/s` floor after the alert has already latched. If confirmed low-volume, no action; alert will self-clear.

## Metric: cc_lb_upstream_failover_total

- **Type**: Counter
- **Labels**: `reason`, `from_kind`, `to_kind`
- **Label Cardinality Bounds**: 4 reasons × 2 kinds × 2 kinds = 16 series.

### Interpretation

Counts requests that moved from one upstream to another before any response reached the client. `reason` is `signer_build_failed`, `sign_failed`, `upstream_401`, or `upstream_429`; `from_kind` and `to_kind` are `anthropic_oauth` or `anthropic_key`. A request tries at most three upstreams, so one request adds at most two increments. Each failover also logs a warning with the source and target upstream names.

### Typical PromQL Query

```promql
sum by (reason, from_kind, to_kind) (rate(cc_lb_upstream_failover_total[15m]))
```

A sustained `upstream_429` rate from `anthropic_oauth` means subscription accounts are rejecting requests that routing still selects; check `/admin/v1/subscription-quotas/latest` for those accounts. A sustained `upstream_401` or `sign_failed` rate points to credentials that need a reconnect.

## Metric: cc_lb_response_body_chunks_total

- **Type**: Counter
- **Labels**: None
- **Label Cardinality Bounds**: One series.

### Interpretation

Counts transport response-body chunks observed by the trace layer. It is a chunk count, not a byte count or an SSE event count. The trace hook cannot see which upstream produced a chunk, so the counter carries no attribution; use `cc_lb_stream_terminations_total{upstream}` or `cc_lb_requests_completed_total{upstream}` for per-upstream signals.

### Typical PromQL Query

```promql
sum(rate(cc_lb_response_body_chunks_total[5m]))
```

## Metrics: request terminal aggregation

Header-time metrics, recorded by the trace layer:

- `cc_lb_requests_started_total{status}` counts proxy responses whose headers are observed by the trace layer.
- `cc_lb_request_headers_duration_seconds` (no labels) measures request start to those proxy response headers.

These header-time metrics include locally generated responses handled inside the trace layer, such as the 404 router fallback, 405, authentication failures, and pre-routing errors, not just upstream responses. Drain rejections bypass the trace layer before authentication and are not counted by the started/header or terminal lifecycle metrics. Neither header-time metric measures terminal completion. The trace hook cannot see principal, upstream, or model, so these metrics carry no attribution labels.

Terminal metrics, recorded once per request by the lifecycle event logger from the assembled lifecycle events:

- `cc_lb_requests_completed_total{source_kind,principal,upstream,model,status,terminal_outcome,client_status_class}` counts the single terminal lifecycle event.
- `cc_lb_request_completion_duration_seconds{source_kind,upstream,model,status,terminal_outcome}` records terminal duration. It deliberately omits `principal`: per-principal latency would multiply the histogram buckets past a safe series budget; per-principal detail lives on `cclb_api_key_*`.
- `cc_lb_request_decisions_total{stage,outcome}` records only observed `route` and `limit` decisions; route and limit outcomes use fixed vocabularies.
- `cc_lb_request_retry_attempts{source_kind,terminal_outcome}` records `max_attempt_num - 1` from the terminal request aggregate, including an observed zero-retry value.
- `cc_lb_audio_tokens_total{principal,upstream,model,direction}` counts audio tokens once per finished request. `direction` is `input`, `cache_read`, `tool_input` or `output`. It is a subset of `cc_lb_tokens_total` and has no series when the provider reports no audio.
- `cc_lb_request_body_size_bytes{source_kind,outcome}` records the request body size of terminal requests that carried one.
- `cc_lb_request_unaccounted_duration_seconds{source_kind,outcome}` records proxy request time not covered by the accounted parent stages, only for proxy requests with complete parent timing.

Attribution labels on the terminal metrics:

- `principal` is the authenticated principal ID, `upstream` is the routed upstream name, and `model` is the model requested in the body (the same values as `cc_lb_tokens_total`).
- `status` is the exact client status code; `client_status_class` is derived from it.
- An attribution stage the request never reached is labelled `none`: an authentication failure has `principal="none"`, a routing failure has `upstream="none"`, and a body without a model has `model="none"`.
- Requests that never reach the credential check (404 router fallback, 405, drain 503, pre-handler timeout) publish no lifecycle events. They are counted only by `cc_lb_requests_started_total`, except drain rejections, which no request metric counts.

Cardinality: the counter is bounded by `principals × upstreams × models × statuses`; `source_kind`, `terminal_outcome`, and `client_status_class` are determined by the status and termination reason and add few series. The histogram drops `principal`, leaving `upstreams × models × statuses × buckets`.

Per-upstream 429 rate:

```promql
sum by (upstream) (rate(cc_lb_requests_completed_total{status="429"}[5m]))
```

Missing lifecycle observations remain absent; the logger never emits zero for an unavailable timing.

## Metric: cc_lb_stream_terminations_total

- **Type**: Counter
- **Labels**: `outcome`, `cause`, `upstream`, `model`
- **Label Cardinality Bounds**: Bounded by `outcomes × causes × upstreams × models`; `outcome` and `cause` use fixed vocabularies.

### Interpretation

Counts how relayed response streams ended: `completed`, `upstream_error`, `proxy_error`, or `client_cancelled`, with a bounded `cause`. `upstream` is the routed upstream name and `model` is the model requested in the body (`none` when the body named none), so provider-side disconnects can be attributed to an upstream without querying request events.

```promql
sum by (upstream, cause) (rate(cc_lb_stream_terminations_total{outcome="upstream_error"}[5m]))
```

## Metric: cc_lb_request_stage_duration_seconds

- **Type**: Histogram
- **Labels**: `source_kind`, `stage`, `outcome`
- **Label Cardinality Bounds**: Fixed. The lifecycle event logger maps inputs to a closed vocabulary and does not add request IDs, principals, models, or other unbounded dimensions.

### Label vocabulary

- `source_kind` ∈ `{proxy, renewal, unknown}`
- `outcome` ∈ `{success, client_cancelled, error, timeout}`
- Parent `stage` ∈ `{auth, request_body_read, proxy_setup, shape, sign, upstream_ttfb, response_body, finalize, renewal_cycle}`
- Overlapping diagnostic components `stage` ∈ `{bulkhead_wait, dns, connect}`
- Elapsed markers inside `response_body`, `stage` ∈ `{first_body_chunk, first_content_delta}`
- Diagnostic I/O `stage` ∈ `{request_body_first_chunk_marker, request_body_receive_marker, request_body_wait_mixed, request_body_process, response_body_wait_mixed, response_body_process, downstream_poll_gap_mixed, retry_overhead_mixed}`

The logger emits only stages available in its bounded per-request aggregate when the terminal lifecycle event arrives. Renewal events emit `renewal_cycle` and do not emit zero-valued proxy stages. A measured fractional or zero-valued I/O stage remains observable. `request_body_chunk_count` remains request-event data; it is not emitted as a duration histogram.

### Boundaries and interpretation

The parent intervals preserve request chronology. Diagnostic components and elapsed markers overlap these intervals; do not sum all stage values to estimate request duration.

- `auth` covers authentication, which finishes before the request body is read.
- `request_body_read` covers handler-side request-body collection.
- `proxy_setup`, `shape`, and `sign` cover the local pre-dispatch parent intervals. `proxy_setup` includes cache keep-alive registration.
- `response_body` selects one parent: completed `stream_total_ms`, buffered `upstream_body_ms`, or partial `upstream_body_ms` for `client_cancelled`.
- `finalize` covers the final local parent interval.
- `retry_overhead_mixed` covers the earlier attempt path only when a retry starts. The final attempt's stage values are reset, so parent accounting includes retry overhead once.

The dispatch and response diagnostics are non-additive:

- `upstream_ttfb` is the accounted inclusive final-attempt parent stage from dispatch start through response headers. It includes bulkhead wait, DNS, TCP/TLS connect, provider generation/transit, and the remaining combined header wait. Do not sum it with its `bulkhead_wait`, `dns`, or `connect` components.
- `bulkhead_wait`, `dns`, and `connect` are overlapping final-attempt diagnostic components, not additional accounted parent stages.
- `first_body_chunk` and `first_content_delta` are distinct elapsed markers inside `response_body`, not parent duration stages. Each is emitted independently only when its terminal stream observation is present. Do not add either marker to `response_body` or to the other marker.

The diagnostic I/O stages have narrower meanings:

- `request_body_first_chunk_marker` and `request_body_receive_marker` are overlapping markers. Do not add them to the request-body parent or to its wait/process split.
- `request_body_wait_mixed` combines client pacing, downstream transit, and runtime scheduling after handler entry. It is not RTT.
- `request_body_process` is elapsed local frame handling, copying, and validation, not CPU time.
- `response_body_wait_mixed` combines provider generation, upstream transit, and runtime scheduling. It is not a pure provider-processing metric. For a realtime or Live connection it covers only the time from the end of an input to the end of its answer.
- `response_body_process` is local relay or buffered-body work contained in the response-body parent.
- `downstream_poll_gap_mixed` is the streamed consumer/backpressure/scheduler gap between a yielded item and the next downstream poll. It is not a TCP acknowledgement, wire delivery, or RTT. Buffered non-stream delivery after finalization is unobserved.

DNS and TCP/TLS connect values are independently available in request-event data and the four-category Logs UI. Header wait and response-frame wait remain combined upstream observations; do not derive a pure provider-processing duration from this histogram.

### Queries

Rate by fixed stage and outcome:

```promql
sum by (stage, outcome) (
  rate(cc_lb_request_stage_duration_seconds_count{source_kind="proxy"}[5m])
)
```

Average inclusive dispatch-to-headers time, queried independently of its components:

```promql
sum(rate(cc_lb_request_stage_duration_seconds_sum{
  source_kind="proxy",
  stage="upstream_ttfb"
}[5m]))
/
sum(rate(cc_lb_request_stage_duration_seconds_count{
  source_kind="proxy",
  stage="upstream_ttfb"
}[5m]))
```

Inspect downstream consumer/scheduler gaps without calling them network RTT:

```promql
histogram_quantile(
  0.95,
  sum by (le) (
    rate(cc_lb_request_stage_duration_seconds_bucket{
      source_kind="proxy",
      stage="downstream_poll_gap_mixed"
    }[5m])
  )
)
```

### Aggregation warning

Do not sum all `stage` series or add their quantiles. Markers and child stages overlap parent intervals, and Prometheus histogram buckets do not preserve per-request correlation. For parent accounting, use the non-overlapping parent stages plus `retry_overhead_mixed` once. For diagnosis, query one child or marker at a time and compare distributions rather than constructing a synthetic critical path.

The per-request Logs UI applies a separate five-group responsibility attribution:

- **Downstream**: observed request-frame waits and streamed downstream poll gaps, with client/transit/backpressure/scheduler caveats.
- **cc-lb**: measured setup, shaping, signing, bulkhead waiting, local body work, and finalization.
- **Upstream net**: observed DNS plus combined TCP/TLS connect only.
- **Upstream wait**: the response-header residual plus response-frame waits. These combine provider generation, upstream transit, and runtime scheduling.
- **Unattributed**: retry aggregates and residual time without a finer ownership witness.

The compact Logs popover and Request Detail Sheet share these totals. The Sheet keeps its chronological timeline and SSE markers separate because responsibility attribution is not a wall-clock sequence. A missing value means not measured; a present zero means measured zero.

## Trace recording cost

Terminal attributes on `proxy.handle` and `proxy.response_stream` use one batched subscriber update per span. Optional values remain absent when they were not measured; recorded zeros and partial usage retain their existing meaning.

OTLP export runs in the background, but span creation and attribute recording still consume CPU on the request path. Verify telemetry changes with alternating before/after proxy measurements on the same host, using the same compiler flags and workload. Include tracing-enabled runs and collector-outage runs; passing the load harness's latency budget alone does not establish that latency stayed unchanged.

Numeric OTLP attributes use integer values for unsigned measurements that fit in signed 64-bit range. Values above `i64::MAX` retain their exact decimal-string representation instead of being rounded or truncated. Query ordinary duration, status, retry, token, stream-count, and byte attributes as integers; treat an above-range string as an explicit overflow case. When OTLP is configured, its tonic transport is built on a dedicated runtime so HTTP/2 encoding and export work do not execute on proxy Tokio workers.

## Troubleshooting

### When hit-rate suddenly drops

Follow these steps to diagnose and resolve a sudden drop in the prompt cache hit-rate.

1. **Check observation_dropped counter for spikes**
   Run a query on `cc_lb_cache_observation_dropped_total`.
   If `queue_full` is spiking, the background worker is bottlenecked.
   A high `below_threshold` count means the incoming prompts might be too short to qualify for caching.

2. **Check write_failed counter**
   Check `cc_lb_cache_observation_write_failed_total`.
   If writes are failing, new observations are not being saved, preventing future hits.

3. **Verify Anthropic upstream availability**
   Ensure the upstream Anthropic endpoints are healthy and returning 200 OK.

4. **Review recent config changes**
   Check if the cache threshold or queue capacity was recently modified.
   Verify if any new upstreams or models were added that might not support prompt caching.

## Vertex token mint metric

`cclb_vertex_token_mint_total{credential_type,outcome}` counts in-process Vertex credential token mints. `credential_type` is `service_account`, `authorized_user`, or `impersonated_service_account`; `outcome` is `success`, `terminal`, or `transient`. The metric never labels by upstream ID, project, location, principal, token, or credential material.

```promql
sum by (credential_type, outcome) (
  rate(cclb_vertex_token_mint_total[5m])
)
```

Use this metric with preflight and terminal-status events. A terminal increase means replacement is required; transient increases should be correlated with provider availability, quota, IAM, or timeout signals. Do not infer billing stops from generic Vertex `FAILED_PRECONDITION`.
