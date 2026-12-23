---
title: Quota routing
description: See how cost-first selection and weekly pacing shape upstream candidate choice.
slug: docs/concepts/quota-routing
---

The subscription preference filter chooses from eligible upstreams with a deterministic key. It considers cache and pricing inputs, quota pressure, urgency, and stable tie-breakers.

## Cost-first selection

For Gemini generation, the built-in subscription preference filter also ranks surviving API keys by expected cache reuse. Without that filter, session continuity and the configured terminal strategy still apply.

When candidate costs are known, cc-lb retains candidates within the configured near-cost band of the cheapest candidate. Candidates without a cost are excluded while any known cost exists. When every cost is unknown, the routing decision keeps the full eligible set.

This keeps a warm, lower-cost candidate in contention without turning cost into a cache-hit guarantee.

## Weekly pace gate

For plans that report a five-hour window, the weekly pace gate suppresses five-hour pressure when usable weekly snapshots show that the current five-hour window is not needed before the weekly reset. Unusable snapshots retain the established conservative fallback. The selection trace records the formula version and bounded pressure fields for diagnosis.

A provider-confirmed `Absent` five-hour window contributes no five-hour pressure and does not trigger the unusable-five-hour fallback. Weekly-only plans route on their reported weekly windows. `Unobserved` (no observation yet) and `Stale` (an outdated actual sample) remain distinct from `Absent` and retain conservative fallback behavior; missing response headers alone do not prove that a window is absent.

## OpenAI subscription credits

Codex OAuth usage polls read the `credits` object from the provider usage response. HTTP response headers provide availability, unlimited, and balance fields when a request completes, while Responses WebSocket `codex.rate_limits` events can also surface explicit `overage_limit_reached` flags and workspace credit depletion (`rate_limit_reached_type: "workspace_member_credits_depleted"`), normalized through `x-codex-credits-limit-reached` on the `unified` stream. The raw balance stays a decimal string in credits; it is not converted to dollars or a utilization percentage. Optional local and cloud message estimates remain informational and never establish capacity.

The admin web labels the balance **Credits** and displays it as a whole number, truncating any decimals. This display does not change the stored balance or routing behavior.

Availability follows explicit provider flags. `overage_limit_reached=true` (from usage polls or WebSocket `codex.rate_limits` events) or workspace credit depletion blocks credit routing even when the provider also reports credits or unlimited access. A balance without an availability flag is unknown. HTTP response header observations do not invent an overage-limit result, so a usage-poll or WebSocket restriction remains effective until newer explicit provider evidence reports that the limit is no longer reached.

When a fresh Codex base window is exhausted and credits are explicitly available or unlimited, the account enters the existing `Overage` tier. Base-positive accounts remain in their normal base tier. Unavailable, blocked, and stale credit observations do not authorize overage routing.

The reported measurements did not include a Codex account with an exhausted base window and usable credits. That runtime request path remains covered by contract-faithful routing tests.

## xAI (`xai_oauth`) weekly and monthly pacing

When a Grok CLI subscription reaches 100%, stateless HTTP Responses requests with known encrypted reasoning can continue on another eligible subscription. If all subscriptions are at 100%, Grok decides whether additional usage is allowed on the current account. Set the team’s additional usage policy in Grok to control credit spending. If an operator disables the original subscription, cc-lb can send the unchanged stateless history to an active Grok CLI subscription on the same team. Both accounts must be allowed for the principal. If no eligible replacement exists, the disabled owner cannot serve the request. Replay requires a matching Grok team ID from the current credentials of all owners and the destination. A team change invalidates earlier team-bound history. Bindings created before cc-lb recorded teams count as part of the original account's current team. [xAI documents](https://docs.x.ai/developers/model-capabilities/text/reasoning#when-encrypted-reasoning-is-dropped) that encrypted reasoning belongs to the team that created it and that another team's reasoning is ignored, not rejected. If team metadata is missing, only the original upstream can serve the request. A confirmed team mismatch or unverifiable mixed history returns HTTP 409.

xAI subscription accounts expose either a `7d` (`xai_weekly`, `604,800s`) or `1mo` (`xai_monthly`, approximated with a `30d` nominal window and `time_ratio` clamped to `[0, 1]`) billing window, with the inactive window marked `Absent`. Because the auxiliary billing meter does not prove whether inference is blocked or extra usage is available, a fresh `100%` meter soft-demotes `xai_oauth` below `UnknownProbe` (keeping `xai_oauth` ahead of `xai_api_key` fallback and reporting `unknown_probe` in the trace) rather than hard-blocking or claiming `Overage`. A stale 100% reading keeps its lower priority until the reported reset or a newer reading shows capacity. An explicit `disabled_reason` or `rejected` status remains a hard negative.

## Muse Code (`muse_oauth`) five-hour and weekly pacing

Muse subscriptions report `muse_5h` and `muse_7d`. They are candidates only for requests from Muse Code, and an inactive subscription gets no preference. `muse_api_key` upstreams remain the fallback and serve all other clients.

At 100% of either window, new generation skips the subscription until that window resets. This applies even when it is the only subscription. A request that references a response, file, container, video, or 3D job still goes to the account that owns it.

## Inspecting a decision

Use request-event and routing metrics to inspect the selected tier, formula version, warning multiplier, and bounded reason fields. Do not treat a routing choice as a promise of a specific provider response or quota outcome.
