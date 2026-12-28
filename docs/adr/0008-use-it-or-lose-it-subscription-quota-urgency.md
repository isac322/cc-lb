# ADR 0008 — Use-it-or-lose-it subscription quota urgency

- Status: Accepted (five-hour pressure amended by ADR 0013 weekly pace gate; trace storage amended by the request diagnostics log, see "Amendment: routing trace storage")
- Date: 2026-07-09
- Ships with: pending
- Supersedes: the retired WRH subscription-preference base-window quota urgency formula and capacity multiplier inside base quota urgency. ADR 0010 keeps this pressure formula but makes base-tier warning signals ranking-neutral; the existing `0.20` warning multiplier remains active only in `Overage`.

## Context

`subscription_preference` currently computes each fresh base-window contribution as:

```text
old_U_w = capacity_multiplier(upstream) * (1 - clamp(utilization_w, 0, 1))^2 / remaining_secs_w
quota_weight = max(old_U_5h, old_U_7d)
effective_weight = quota_weight * cache_weight_multiplier(cache_ratio) * warning_multiplier
```

That formula is a seconds burn-pressure score. It grows as reset approaches, but it also rewards raw headroom even when the upstream is already on pace and embeds plan capacity directly into quota urgency. During the quota-lab design pass we separated three concerns:

1. eligibility/safety decides whether a candidate can participate;
2. quota urgency should mean the marginal pressure to use quota before it resets;
3. cache and selection scalarization remain outside the quota pressure itself.

Operationally this ADR targets the cache-hit-0 or no-useful-cache path, but the implementation must not break cache-positive behavior. The existing WRH code multiplies quota, cache, and warning factors, so a formula that returns exact zero for on-pace candidates would also nullify cache affinity. The chosen implementation therefore separates the traceable pressure `U` from the WRH quota factor `1 + U`.

Recent local SQLite inspection of the user-service database confirmed that provider warning fields are external Anthropic signals and are persisted in subscription quota latest/checkpoint tables. They are not derived from the quota formula. `allowed_warning` and finite `utilization >= surpassed_threshold` remain warning-positive for classification and observability, but do not change `KnownBase` or `PartialBase` ranking.

## Decision

Replace the base-window quota pressure for stable base windows `5h` and `7d`, and the exact `claude-fable-5` model's `7d_fable` window, with:

```text
remaining_ratio_w = 1 - clamp(utilization_w, 0, 1)
time_ratio_w      = clamp((resets_at_w - now) / window_len_secs_w, 0, 1)
target_w          = max(time_ratio_w ^ gamma_w, floor_w)
U_w               = max(0, ln(remaining_ratio_w / target_w))
```

Hardcoded defaults:

```text
window_len_5h = 18_000 seconds
window_len_7d = 604_800 seconds
gamma_5h      = 1.0
gamma_7d      = 1.3
floor_5h      = 0.01
floor_7d      = 0.01
smoothmax_p   = 6.0
w7            = 1.0
```

`7d_fable` uses the same length, gamma, and floor as shared `7d`. `floor` is a near-reset cap on the denominator. It is not a warning threshold and not an early-start threshold. `gamma_7d = 1.3` makes weekly pressure rise earlier and smoother than the linear 5h target. A missing, stale, missing-utilization, missing-reset, or already-elapsed base window contributes `0` to the base pressure vector. For exact Fable, such a scoped observation remains `Unknown` for tier completeness, so missing data produces `PartialBase` rather than being treated as known-neutral.

For exact canonical `claude-fable-5`, first combine shared and scoped weekly pressure symmetrically, then combine 5h and effective weekly pressure:

```text
U_weekly = (U_7d^p + U_fable^p)^(1/p)
quota_pressure = (U_5h^p + (w7 * U_weekly)^p)^(1/p)
```

With `p = 6` and `w7 = 1`:

```text
U_weekly = (U_7d^6 + U_fable^6)^(1/6)
quota_pressure = (U_5h^6 + U_weekly^6)^(1/6)
```

All other models retain the existing two-window weighted smoothmax because `7d_fable` is not relevant to them:

```text
quota_pressure = (U_5h^p + (w7 * U_7d)^p)^(1/p)
```

With the hardcoded defaults:

```text
quota_pressure = (U_5h^6 + U_7d^6)^(1/6)
```

For `KnownBase` and `PartialBase` tier buckets, use the pressure in WRH through a neutral baseline:

```text
quota_weight_factor = if bucket_total_pressure < EPSILON {
    1.0
} else {
    1.0 + quota_pressure
}

effective_weight = quota_weight_factor * cache_weight_multiplier(cache_ratio)
score            = -ln(hash_to_open_unit(hash)) / effective_weight
winner           = argmin(score)
```

The `1 + quota_pressure` baseline is load-bearing. It keeps on-pace candidates selectable and lets cache-positive candidates still benefit from the cache multiplier. Base-tier provider warnings do not alter this factor or the later cost-first ranking. Positive quota pressure still biases selection toward upstreams whose quota is most likely to be wasted at reset.

`Overage` and `UnknownProbe` are not base-pressure tiers and do not use `1 + quota_pressure`:

```text
overage_bucket_total = sum(existing_overage_urgency_i)
overage_quota_weight_factor_i = if overage_bucket_total < EPSILON {
    1.0
} else {
    existing_overage_urgency_i
}

unknown_probe_quota_weight_factor = 1.0
```

The overage formula, its eligibility, and its uniform fallback therefore remain byte-for-byte behaviorally unchanged. `UnknownProbe` continues to have zero raw urgency and always reaches the existing uniform fallback. The `0.20` warning multiplier remains a ranking input in `Overage`; `KnownBase` and `PartialBase` use a neutral warning multiplier of `1.0`.

Remove the old base `capacity_multiplier` from quota urgency. Do not delete or reinterpret `plan_capacity_ratio`; it remains useful for admin analytics and future policy experiments. Overage tier urgency remains out of scope for this ADR and should keep its existing formula and fallback behavior unless a later ADR revisits overage routing.

Keep existing eligibility and safety behavior:

- Fresh `rejected`, fresh `disabled_reason`, and fresh finite `utilization >= 1.0` remain hard negatives. Later amended for [passed resets](#amendment-passed-resets).
- Fresh `allowed_warning`, or fresh `allowed` with finite `utilization >= surpassed_threshold`, remains warning-positive.
- Warning-positive candidates remain routable. Their ranking multiplier is `1.0` in `KnownBase` and `PartialBase`; a warning-positive candidate forced into `Overage` retains `OVERAGE_WARNING_MULTIPLIER = 0.20`.
- Tier order remains `KnownBase > PartialBase > Overage > UnknownProbe`.
- Cache multiplier and cache-affinity key selection remain unchanged.

The existing non-Fable subscription-preference salt and trace version remain byte-identical `v11`. Exact canonical `claude-fable-5` uses a scoped salt containing the exact token `v11-fable` and reports `v11-fable` in `rendezvous_salt_version` for base, partial, and unknown-probe selection. Overage selection retains the frozen v10 salt for every model, including Fable.

## Trace and storage decision

The full all-candidate routing trace lives in `RequestEvent.routing_trace` in memory and is emitted to the `cc_lb.request_diagnostics.v1` stdout log when `observability.request_diagnostics_log = true`:

```text
routing_trace.stages[*].subscription_preference.candidates[]
```

Extend each `CandidateUrgency` JSON entry with additive fields:

```text
quota_urgency_5h: Option<f64>
quota_urgency_7d: Option<f64>
quota_urgency_combined: Option<f64>
quota_weight_factor: f64
quota_uniform_fallback: bool
```

Keep the existing `urgency` field as the effective WRH weight and keep the existing `quota_urgency` field populated with the combined base pressure for v11 rows. The v11 salt and this ADR define the semantic era.

Field semantics are tier- and era-specific:

- For every v11 or v11-fable `KnownBase` or `PartialBase` candidate, `quota_urgency_5h`, `quota_urgency_7d`, and `quota_urgency_combined` are `Some(value)`. For v11-fable, `quota_urgency_7d` is effective weekly pressure, not raw shared-7d pressure. Missing, stale, malformed, or elapsed windows contribute zero; an unusable scoped Fable observation also remains unknown for tier completeness.
- For v11 `Overage` and `UnknownProbe` candidates, those three base-pressure fields are `None`. `quota_urgency` retains the existing raw overage urgency for `Overage` and is `0.0` for `UnknownProbe`.
- `quota_weight_factor` contains the tier-specific factor actually multiplied into WRH: `1 + combined` or `1.0` for base tiers, existing raw overage urgency or `1.0` for `Overage`, and `1.0` for `UnknownProbe`.
- `quota_uniform_fallback` reports whether that candidate's selected tier bucket used its uniform quota fallback.
- Historical pre-v11 JSON has none of the additive fields. Deserialization must default `quota_weight_factor` to `1.0`, `quota_uniform_fallback` to `false`, and the three `Option<f64>` fields to `None`; consumers must treat these defaults as compatibility placeholders and use `rendezvous_salt_version` to determine semantics.

Add nullable chosen-upstream columns to `request_events_v1` for aggregate queries:

```text
quota_weight_factor
quota_cache_multiplier
quota_effective_weight
quota_uniform_fallback
```

These columns store only the selected/kept upstream's values. The payload JSON remains the source for the chosen upstream's urgency values (the top-level `quota_urgency_5h`, `quota_urgency_7d`, and `quota_urgency_combined` keys) and `quota_warning_multiplier`. Every losing candidate's values live in `routing_trace`, which the amendment below may move out of the database. Existing rows are not backfilled.

Selection for these columns is by the terminally resolved/kept upstream ID. If that ID does not match a `CandidateUrgency` entry in the subscription-preference trace, all four chosen-upstream columns remain `NULL`; values must never be copied from the formula winner or the first candidate as a fallback.

Add SQLite migration `0048_request_events_quota_urgency.sql` with nullable `REAL` columns and a nullable checked `INTEGER` (`0`/`1`) for `quota_uniform_fallback`. Add Postgres migration `0078_request_events_quota_urgency.sql` with nullable `DOUBLE PRECISION` columns and nullable `BOOLEAN`. Neither migration may set non-null defaults or execute an `UPDATE` backfill.

## Amendment: routing trace storage

`routing_trace` is one of the five request-event diagnostic fields, with `cache_breakpoints`, `cache_control_message_indices`, `iterations`, and `internal_errors`. `request_events_v1` stores only typed relational columns (`payload` is dropped), so those five diagnostic fields are not persisted in the database. With `observability.request_diagnostics_log = true`, each stored row produces a `cc_lb.request_diagnostics.v1` stdout line that carries the full trace alongside outcome and session-correlation scalars. The exception is cache-keepalive renewal rows whose lifecycle events were dropped or that were finalized after the assembler stopped; they get no line (`docs/consistency-contract.md`, "Request events and dashboards").

Candidate-level quota urgency values (`quota_urgency_5h`, `quota_urgency_7d`, `quota_urgency_combined`, `warning_multiplier`, `formula_winner_upstream_id`, `kept_upstream_id`) live in `routing_trace.stages[*].subscription_preference` on the diagnostics log line rather than as duplicate top-level request-event columns.

## Consequences

### Positive

- Quota pressure now answers the policy question: “will this quota be wasted if we do not use this upstream before reset?”
- 7d can dominate when weekly waste risk is the binding constraint; 5h is not hard-prioritized over 7d.
- Capacity no longer overrides quota urgency or creates a feedback loop where larger plans receive traffic merely because they are larger.
- Cache-positive and on-pace candidates remain selectable because WRH uses `1 + pressure`, not raw pressure.
- Warning signals stay independent from the pressure formula and remain observable without penalizing base-tier candidates; the Overage penalty remains unchanged.
- The all-candidate trace in the request diagnostics log keeps full candidate-level debugging without bloating `request_events_v1`.

### Negative

- Exact Fable routing distribution changes immediately on deployment because its formula and scoped salt change; non-Fable distribution does not move.
- `quota_urgency` historical rows are not directly comparable across v10 and v11 without checking `rendezvous_salt_version`.
- The formula is more complex than old burn pressure; tests must carry golden numeric examples for reviewability.
- `1 + pressure` means quota pressure is a bias on top of a neutral baseline, not an absolute gate. This is intentional, but operators must read `quota_urgency_combined` rather than `effective_weight` to understand raw quota pressure.

### Neutral

- Runtime config remains unchanged.
- Overage fallback remains unchanged.
- Existing subscription quota tables and columns, including `status` and `surpassed_threshold`, remain unchanged.
- Existing cache pricing and cache multiplier constants remain unchanged.

## Alternatives considered

- **Use raw `U` directly as `quota_weight`.** Rejected because on-pace candidates would get effective weight zero, which also nullifies cache multiplier and changes cache-positive semantics.
- **Use a tiny floor such as `max(U, EPSILON)`.** Rejected because it technically avoids infinity but still makes cache multiplier practically irrelevant when another candidate has positive pressure.
- **Keep old capacity multiplier.** Rejected because capacity belongs outside raw quota pressure and can override the use-it-or-lose-it policy.
- **Strict 5h-first with 7d as a tie-breaker.** Rejected because 7d can be the binding reset/waste constraint and should be able to dominate.
- **Raw sum of U5 and U7.** Rejected because a single request consumes both windows; hard summation double-counts more than a max-like smoothmax.
- **Hard max of U5 and U7.** Rejected because it discards secondary pressure when both windows are high.
- **Expose formula knobs immediately.** Rejected for first rollout to keep the production change small and testable.
- **Shadow only.** Rejected by operator decision; this ADR plans a direct replacement with local regression coverage.

## Verification

Implementation must include local regression tests for:

- Exact formula values for representative 5h and 7d scenarios.
- Exact Fable weekly and final pressure values, including smoothmax being greater than max but less than raw sum and degeneration to shared 7d when scoped pressure is zero.
- `gamma_7d = 1.3` producing earlier/smoother weekly pressure than gamma 1.
- Near-reset floor cap: denominator never falls below `0.01`.
- Missing/stale/elapsed base windows contributing zero pressure.
- Missing/stale/malformed/elapsed Fable observations contributing zero while preserving `PartialBase` completeness semantics.
- Capacity ratio changes not changing base quota pressure.
- Cache multiplier outputs unchanged for fixed cache inputs.
- Cache-hot on-pace candidates keeping finite effective weight through `1 + pressure`.
- All-on-pace base buckets using a neutral warning multiplier of `1.0`.
- Allowed-to-warning and surpassed-threshold transitions preserving `KnownBase` and `PartialBase` winners, including zero-pressure ties, while warning-positive `Overage` selection retains the `0.20` multiplier.
- Two otherwise-equal Fable candidates receiving different pressure, effective weights, and routing distribution from scoped weekly pressure.
- All-candidate routing trace carrying U5/U7/combined/factor fields in the diagnostics log line.
- Historical v10 payload JSON deserializing with the documented compatibility defaults.
- Winner and losing candidates carrying distinct per-candidate trace values.
- Overage-tier scoring remaining identical to v10, including non-uniform urgency differentiation and uniform fallback.
- Chosen-upstream request-event columns round-tripping through SQLite and Postgres adapters.
- Direct SQL assertions proving all eight dedicated columns are written independently of payload JSON, remain `NULL` for a trace/upstream mismatch, and stay `NULL` for pre-migration/historical rows.
- Exact Fable `v11-fable` salt/version and non-Fable fixed v11 winner/hash/trace invariance.
- Overage selection retaining the v10 salt for Fable and non-Fable models.

## Future work

- Expose formula constants as per-principal config after production behavior is understood.
- Add replay comparison tooling over historical SQLite request events if local regression tests are insufficient for future tuning.
- Revisit overage urgency with a separate ADR if overage routing starts depending on the same use-it-or-lose-it semantics.
- Consider admin UI charts over the new chosen-upstream trace columns after enough production data accumulates.

## Amendment: passed resets

A fresh reading that is `rejected` or at 100% blocks the account only until the window's reported reset. From then on the window is unknown until the next reading, as it already is for a stale reading, because the provider restores the allowance at the reset. A window without a reported reset keeps blocking, and so does `disabled_reason`.

## Amendment: xAI (`xai_oauth`) Option B quota routing

`subscription_preference` supports `Provider::Xai` (`xai_oauth` base windows `xai_weekly` and `xai_monthly`, with `xai_api_key` as fallback):

- **Window lengths and approximation:** `xai_weekly` uses `window_len_7d = 604_800` seconds, `gamma_7d = 1.3`, `floor_7d = 0.01`. Because xAI's `v1/billing` period omits explicit period-start bounds on monthly cycles, `xai_monthly` uses a fixed 30-day nominal (`30 * 86_400 = 2_592_000` seconds) with `gamma_7d = 1.3`, `floor_7d = 0.01`, and `time_ratio` clamped to `[0.0, 1.0]` across 28–31 day months. xAI exposes no `5h` window, so `U_5h = 0` and the weekly pace gate keeps `true`. The inactive period is recorded as `Absent` and skipped for completeness, so an active fresh reading places the candidate in `KnownBase`.
- **Meter-only soft-demotion (no unproved `HardNegative` or `Overage`):** Because xAI's auxiliary billing meter does not prove whether inference is blocked or extra usage is available, a fresh `utilization >= 1.0` reading without `disabled_reason` or `status == "rejected"` classifies as `SoftDemoted` (internal bucket 4, strictly ordered `KnownBase > PartialBase > Overage > UnknownProbe > SoftDemoted` before cost/cache selection). It serializes in traces and metrics as `SubscriptionTier::UnknownProbe` with `switch_gate_reason = "xai_subscription_meter_exhausted_soft_demoted"`, keeps `subscription_hard_blocked == false`, and remains ahead of `xai_api_key` fallback. Meter-only demotion persists through stale observations until the reported reset or a newer reading shows capacity. Explicit `disabled_reason` or `status == "rejected"` remains `HardNegative`.
- **Cache partitioning:** `SubscriptionQuotaCache` partitions `xai_weekly` and `xai_monthly` to `xai_oauth` snapshots only (`snapshot_for_upstream_kind`), leaving non-xAI candidate snapshot allocations unchanged.

## Amendment: Muse (`muse_oauth`) quota routing

`subscription_preference` supports `Provider::Muse` with the base windows `muse_5h` and `muse_7d`, and keeps `muse_api_key` as fallback:

- **Eligibility comes first.** A `muse_oauth` upstream is a candidate only for a request from Muse Code. An account whose subscription is inactive gets no subscription preference. See [ADR 0020](0020-muse-provider.md).
- **Exhaustion blocks.** Meta reports both windows as subscription allowances and documents that work stops at either limit. A reading at or above 100% is stored as `rejected` and excludes the account from new generation until the window resets. This differs from xAI's soft demotion, where the billing meter does not prove that inference is blocked. A sole candidate gets no exception.
- **Owned state stays pinned.** A request for a response, file, container, video or 3D job continues to use the owning account.
