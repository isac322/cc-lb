---
title: Metrics
description: Use bounded metrics to diagnose stream completion, scheduler work, and runtime state.
slug: docs/reference/metrics
---

Metrics are designed for diagnosis without putting secrets or unbounded request text into labels.

## Request counts

`cc_lb_requests_completed_total{source_kind,principal,upstream,model,status,terminal_outcome,client_status_class}` counts each request that reached the credential check exactly once, when its lifecycle ends. `principal` is the authenticated principal ID, `upstream` the routed upstream name, and `model` the model requested in the body. An attribution stage the request never reached is labelled `none`; for example, an authentication failure has `principal="none"`. `cc_lb_request_completion_duration_seconds{source_kind,upstream,model,status,terminal_outcome}` records the matching duration without a `principal` label to bound histogram cardinality.

For example, the per-upstream 429 rate is `sum by (upstream) (rate(cc_lb_requests_completed_total{status="429"}[5m]))`.

`cc_lb_requests_started_total{status}` and `cc_lb_request_headers_duration_seconds` are recorded when response headers are sent, including local responses such as the 404 fallback, 405, and authentication failures. They carry no principal, upstream, or model labels. `cc_lb_response_body_chunks_total` counts transport body chunks and is also unattributed.

## Stream termination

`cc_lb_stream_terminations_total{outcome,cause,upstream,model}` counts response body outcomes per routed upstream and requested model. Use it with request correlation logs to distinguish an upstream error from a client cancellation.

## Upstream health

`cc_lb_circuit_breaker_state{upstream}` is `0` when the breaker is closed, `1` when it is half-open, and `2` when it is open. The `upstream` label is the upstream ID; `GET /admin/v1/upstreams` lists the IDs. HTTP and WebSocket requests to an upstream share one breaker.

Every upstream has a series, even without traffic. After you delete an upstream, its series reads `0` until the process restarts, and then it is gone.

`cc_lb_upstream_health_transitions_total{upstream,from,to,reason}` counts health changes by upstream ID. `cc_lb_routing_health_panic_total` counts requests routed while every candidate was degraded.

## Prompt-cache prediction

`cc_lb_cache_prediction_total{outcome}` is a counter that compares the latest successful route prediction with the final observed provider result at request level. It is emitted only when the client status is 200, cache breakpoints are present, and usage is observed.

A positive prediction is `predicted_cache_read_tokens=Some(n)` where `n > 0`. `Some(0)` and `None` are grouped as no positive prediction; `None` means prediction metadata was unavailable, not that the router explicitly predicted a miss. An actual hit has final `cache_read_input_tokens > 0`; cache creation without a cache read is an actual miss.

| Outcome | Meaning |
| --- | --- |
| `predicted_hit_actual_hit` | Positive prediction and actual hit |
| `unpredicted_hit` | No positive prediction and actual hit |
| `predicted_miss_actual_miss` | No positive prediction and actual miss |
| `predicted_hit_actual_miss` | Positive prediction and actual miss |

The metric measures binary request-level comparison, not token-estimation accuracy or miss-reason attribution. Dropped lifecycle events or evicted partials can omit samples or leave prediction context incomplete; this is best-effort telemetry, not exact accounting.

The share of actual hits with no positive prediction is:

```text
sum(rate(cc_lb_cache_prediction_total{outcome="unpredicted_hit"}[5m]))
/
(
  sum(rate(cc_lb_cache_prediction_total{outcome="predicted_hit_actual_hit"}[5m]))
  + sum(rate(cc_lb_cache_prediction_total{outcome="unpredicted_hit"}[5m]))
)
```

This ratio is the share of actual hits with no positive prediction. It is undefined when there are no actual hits.

## Request diagnostics log

`cc_lb_request_diagnostics_lines_total{outcome}` counts stdout diagnostics lines when `observability.request_diagnostics_log` is on. `outcome` is `written`, `encode_error`, or `write_error`.

Lines that never reach the writer increment `cc_lb_dropped_events_total{reason}` with one of these reasons:

| Reason | Cause |
| --- | --- |
| `request_diagnostics_queue_full` | The queue was full with the strip off. A backfill restores the line. |
| `request_diagnostics_strip_send_timeout` | With the strip on, the queue stayed full for 500 ms. |
| `request_diagnostics_strip_queue_full` | With the strip on, the queue was full while the sink was still recovering from a timeout. |
| `request_diagnostics_queue_closed` | The sink had already shut down. |
| `request_diagnostics_job_panic` | Writing one line panicked. |
| `request_diagnostics_worker_panic` | The writer thread panicked. |
| `request_diagnostics_shutdown_timeout` | Shutdown stopped waiting for a stalled stdout after 2 seconds; counts every line the writer had not finished, queued or in flight. |

Any `request_diagnostics_strip_*` drop is permanent loss of that request's diagnostic fields, so alert on any increase. With strip on, `request_diagnostics_shutdown_timeout` is permanent loss too. See [Request diagnostics log](/docs/operations/observability/#request-diagnostics-log) for delivery semantics.

## Scheduler metrics

- `cclb_scheduler_jobs_total` tracks registered job lifecycle events.
- `cclb_scheduler_job_duration_seconds` records handler duration by job type.
- `cclb_scheduler_failures_total` counts terminal job failures.
- `cclb_scheduler_init_failure` reports scheduler initialization state.
- `cclb_scheduler_prune_rows_removed_total` counts bounded cleanup results.

Job labels are bounded to registered types and lifecycle statuses. Scheduler failure views expose sanitized reasons and hashed summaries rather than prompts or credentials.

## Routing and runtime diagnosis

Routing traces record the selected tier, formula version, warning multiplier, and bounded selection reason. Runtime status includes the last apply error and timestamps for operational actions. Combine these views when a resource update is accepted but traffic still follows an earlier view.

## Federated token exchange metrics

- `cclb_federation_exchange_total{outcome}` counts RFC 7523 `POST /v1/oauth/token` and `POST /anthropic/v1/oauth/token` exchange outcomes (`issued` or bounded error outcome labels).
- `cclb_federation_exchange_audit_suppressed_total` counts suppressed rate-limited failure audit writes.
- `cclb_federation_exchange_outcome_audit_dropped_total{reason}` counts dropped exchange outcome audit rows (`storage_error`, `timeout`, `shutdown_timeout`, `queue_full`, `shutting_down`).
