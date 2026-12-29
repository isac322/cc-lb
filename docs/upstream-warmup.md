# Upstream Warm-up

Warm-up sends a small provider request to start idle subscription quota windows.

## What it does

Warm-up supports Anthropic OAuth, OpenAI ChatGPT OAuth, and Gemini OAuth with either the `gemini_cli` or `antigravity` profile. It periodically sends a small provider request to keep reported subscription quota windows active. Warm-up targets the provider-specific windows below and automatically skips targets the account reports as absent. Weekly-only accounts, including Claude accounts without a five-hour limit and OpenAI Pro accounts, never use a five-hour cadence; they warm their weekly window instead.

Neither `xai_api_key` nor `xai_oauth` is warmed. Grok subscriptions report billing-period quotas (`xai_weekly` / `xai_monthly`, with `xai_monthly` untimed) rather than rolling activity-triggered windows, so `xai_oauth` is excluded from scheduled warm-up unless rolling windows are verified.

`muse_oauth` warm-up is opt-in and off by default. Meta limits a Muse Code subscription to the Muse Code client, and a warm-up is a request that cc-lb creates itself, so check Meta's terms before you turn it on. cc-lb does not warm `muse_api_key`, where the request would be billed.

### Lanes

Each quota group an upstream can warm is a lane. Every supported upstream has a `primary` lane. Gemini OAuth upstreams also have a `third_party` lane for the Claude and GPT-OSS models, because that group resets on its own clock.

| Upstream kind | Lane | Target windows |
| --- | --- | --- |
| `anthropic_oauth` | `primary` | `5h`, `7d` |
| `openai_oauth` | `primary` | `5h`, `7d` |
| `gemini_oauth` | `primary` | `gemini_5h`, `gemini_7d` (Gemini models) |
| `gemini_oauth` | `third_party` | `third_party_5h`, `third_party_7d` (Claude and GPT-OSS models) |
| `muse_oauth` | `primary` | `muse_5h` (an exhausted `muse_7d` blocks the lane) |

Each lane has its own schedule, weekly-exhaustion skip, and attempt history. An exhausted `gemini_7d` window blocks only the Gemini lane, and an exhausted `third_party_7d` window blocks only the Claude/GPT-OSS lane.

Only the `antigravity` profile serves the Claude/GPT-OSS group. For a `gemini_cli` credential, the `third_party` lane is skipped with `quota_group_unavailable`, is not rescheduled, and the watchdog does not seed it.

An explicitly absent window is excluded. Accounts that report no five-hour limit, such as verified Claude Ultra and OpenAI Pro accounts, warm up on their weekly window.

`warmup_enabled` defaults to `false` for `muse_oauth` and to `true` for the other three OAuth kinds created through `POST /admin/v1/upstreams` or the OAuth sign-in flow. The flag covers every lane of the upstream. Upstreams with `warmup_enabled` off and upstreams without OAuth credentials do not send warm-up requests. Warm-up does not check `enabled`: an upstream that is turned off for routing still sends scheduled and manual warm-ups while `warmup_enabled` is on. The admin web turns both off together; an API client must set `warmup_enabled` to `false` as well. API-key upstreams do not support warm-up. Use the admin API for the toggle, status, manual fire, and history.

### Provider requests and models

Every provider uses the same credential signing and request shaping as proxied traffic:

- Anthropic sends `POST /v1/messages` to `claude-haiku-4-5-20251001` with `max_tokens: 1`.
- OpenAI sends a ChatGPT Codex `POST /responses` request with `stream: true`, `store: false`, instructions, and one user message `"."`. It reads the SSE stream to completion and parses the Codex quota and credit response headers. HTTP response headers do not report `overage_limit_reached`; that restriction comes from the usage poll or live Responses WebSocket `codex.rate_limits` events.
- Gemini sends `generateContent` with one user message `"."` and `maxOutputTokens: 1`. The issuing OAuth profile determines the envelope, host, user agent, and project. The `primary` lane uses `gemini_model` for Gemini CLI credentials and `gemini_antigravity_model` for Antigravity credentials. The `third_party` lane sends the same request through the Antigravity envelope, with the Claude/GPT-OSS model below.

- Muse sends `POST /v1/responses` with `stream: true`, `max_output_tokens: 16` and one user message `"."`. It uses the exchanged key and identifies itself as `cc-lb/<version>`, not as Muse Code.

OpenAI, Gemini and Muse models are configurable:

```toml
[warmup]
openai_model = "gpt-6.1-sol"
gemini_model = "gemini-2.5-flash-lite"
gemini_antigravity_model = "gemini-3.8-flash-tiered"
gemini_third_party_model = "claude-sonnet-5-5-low"
muse_model = "muse-spark-1.3"
```

These are the defaults. Choose a model available to the connected subscription. Each primary-lane model must belong to the account profile's Gemini models quota group; a model outside that group, such as `gemini-2.5-flash-lite` on Antigravity, returns 200 but does not start the five-hour or weekly window. Antigravity model IDs carry a variant suffix such as `-tiered` or `-high`. Google retires IDs without notice, and a retired ID fails every warm-up with 404 `not_found`; override the model in `[warmup]` until a release updates the default. `gemini_model` applies only to Gemini CLI credentials. `gemini_third_party_model` must start with `claude-` or `gpt-oss-`; any other value fails at config load. It must also belong to the Claude and GPT quota group that Google lists in the quota response (currently Claude Opus 5.5 and Claude Sonnet 5.5); an older model such as `claude-sonnet-4-6` returns 200 but does not start either window.

Gemini responses do not include quota headers. After a 2xx warm-up response, cc-lb waits 10 seconds and polls Gemini quota for the lane, and judges the attempt only from that poll's response. Gemini reports an unused window either as rolling (zero usage and a reset that moves with each poll) or as zero usage with no reset at all. A running window has a fixed reset, either the request time plus the window length or, when the request follows a window that just expired, the previous reset plus the window length. A window whose reset does not reach past the reset cc-lb knew before the request was already running and does not count as evidence. If every reported target window is running and at least one reaches a new reset, the attempt is recorded as `success` with the observed reset. If any target window is still rolling, or still reports zero usage without a reset, the attempt is recorded as `permanent_failure` with reason `window_not_started`, so a busy weekly window cannot hide an unstarted five-hour window. The next attempt is then scheduled like a success, after the reported reset of the lane's shortest present window. When no target window reports a reset, as when every window is unused, the next attempt comes one window length later: five hours when the lane's five-hour window is present, otherwise seven days. If the poll cannot decide, the attempt is recorded using the normal response classification.

Muse responses do not include quota headers either, so cc-lb verifies them with the same delayed poll. While no five-hour window is open, Meta's usage reading omits it. cc-lb records that as an unused window, and the next poll sends a warm-up if none is scheduled.

### Shape plugins

`warmup_dialect_plugin` is available for all four OAuth kinds. The selected plugin receives the minimal native request before the normal credential signer runs:

| Upstream kind | Required shape export | Plugin input |
| --- | --- | --- |
| `anthropic_oauth` | `cc_lb_shape_anthropic` or the legacy `cc_lb_shape` | Anthropic `/v1/messages` |
| `openai_oauth` | `cc_lb_shape_openai` | OpenAI `/v1/responses` body, before Codex OAuth signing |
| `gemini_oauth` | `cc_lb_shape_gemini` | Native Gemini `generateContent` body, before the Code Assist envelope and OAuth signing. Both lanes use the same plugin; the request path names the lane's model. |
| `muse_oauth` | `cc_lb_shape_muse` | Meta `/v1/responses` body, before signing with the exchanged key |

The admin API rejects OpenAI, Gemini or Muse plugin assignments with `400 warmup_plugin_unsupported_provider` when the uploaded artifact's registry capabilities lack that provider's shape export. A response-transform hook alone is not sufficient, and legacy unqualified shape exports apply only to Anthropic. An incompatible plugin that is replaced after assignment fails warm-up explicitly rather than silently sending the untransformed request.

## Re-enabling per upstream

To turn warm-up back on for an upstream you previously disabled, send a PATCH request to the admin API. Set the `warmup_enabled` field to `true` in the request body. PATCH requires an `If-Match` ETag from a prior GET to prevent lost updates. The upstream must already hold OAuth credentials; otherwise the request returns `400 warmup_requires_oauth_credentials`.

These examples use the default admin listener at `http://[::1]:9090` (`[::1]:9090`). Use your configured admin address if you changed the listener.

```bash
# 1. fetch current revision
ETAG=$(curl -sI http://[::1]:9090/admin/v1/upstreams/11111111-2222-3333-4444-555555555555 \
  -H "Authorization: Bearer $ADMIN_TOKEN" | grep -i '^etag:' | awk '{print $2}' | tr -d '\r')

# 2. PATCH with If-Match
curl -X PATCH http://[::1]:9090/admin/v1/upstreams/11111111-2222-3333-4444-555555555555 \
  -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -H "If-Match: $ETAG" \
  -d '{"warmup_enabled": true}'
```

## Disabling per upstream

To disable warm-up for a specific upstream, send a PATCH request to the admin API with `If-Match` from a prior GET.

```bash
ETAG=$(curl -sI http://[::1]:9090/admin/v1/upstreams/11111111-2222-3333-4444-555555555555 \
  -H "Authorization: Bearer $ADMIN_TOKEN" | grep -i '^etag:' | awk '{print $2}' | tr -d '\r')

curl -X PATCH http://[::1]:9090/admin/v1/upstreams/11111111-2222-3333-4444-555555555555 \
  -H "Authorization: Bearer $ADMIN_TOKEN" \
  -H "Content-Type: application/json" \
  -H "If-Match: $ETAG" \
  -d '{"warmup_enabled": false}'
```

## Emergency stop

To stop warm-up across all supported OAuth upstreams, disable their flags in the database. The update bumps `spec_revision` and `updated_at` so admin replicas pick up the change on the next reconcile. `updated_at` is integer Unix seconds on SQLite and `TIMESTAMPTZ` on PostgreSQL.

If cc-lb runs in a container, stop it before you open the SQLite file from the host. On Docker Desktop or OrbStack, opening the file while cc-lb is running can lose later writes.

**SQLite (default):**

```sql
UPDATE upstream_spec_v1
SET warmup_enabled = false,
    spec_revision = spec_revision + 1,
    updated_at = unixepoch()
WHERE kind IN ('anthropic_oauth', 'openai_oauth', 'gemini_oauth', 'muse_oauth')
  AND deleted_at IS NULL;
```

**PostgreSQL:**

```sql
UPDATE upstream_spec_v1
SET warmup_enabled = false,
    spec_revision = spec_revision + 1,
    updated_at = NOW()
WHERE kind IN ('anthropic_oauth', 'openai_oauth', 'gemini_oauth', 'muse_oauth')
  AND deleted_at IS NULL;
```

## Manual fire

Use `POST /admin/v1/upstreams/{id}/warmup/fire-now`. Manual fire uses the stored OAuth credential and sends at once. Unlike scheduled warm-up, it does not check whether a window is already running or the weekly limit is used up. It sends nothing when `warmup_enabled` is off (`400 warmup_disabled`), when the upstream has no OAuth credential, or when the lane is ineligible. Add `?lane=third_party` to warm a Gemini upstream's Claude/GPT-OSS group; the default is `primary`. A lane the upstream kind does not have returns `400 warmup_lane_unsupported`, and an unknown lane name returns `400 invalid_warmup_lane`. If the lane is ineligible, nothing is sent and the attempt is recorded as skipped with `quota_group_unavailable`.

## Status and history

`GET /admin/v1/upstreams/{id}/warmup` returns one entry per lane:

```json
{
  "upstream_id": "11111111-2222-3333-4444-555555555555",
  "dialect_plugin": null,
  "lanes": [
    {
      "lane": "primary",
      "eligible": true,
      "ineligible_reason": null,
      "target_windows": ["gemini_5h", "gemini_7d"],
      "next_scheduled_at_unix_secs": 1760003600,
      "last_attempt": null,
      "recent_attempts": []
    },
    {
      "lane": "third_party",
      "eligible": false,
      "ineligible_reason": "profile_unsupported",
      "target_windows": ["third_party_5h", "third_party_7d"],
      "next_scheduled_at_unix_secs": null,
      "last_attempt": null,
      "recent_attempts": []
    }
  ]
}
```

`target_windows` lists the lane's windows whose latest stored sample is not `Absent`. `ineligible_reason` is `profile_unsupported` when the credential profile cannot serve the group, or `quota_group_absent` when every target window is reported absent. `recent_attempts` holds the lane's last 10 attempts.

Every attempt record carries a `lane` field. Attempts recorded before lanes existed read back as `primary`. `GET /admin/v1/upstreams/{id}/warmup/attempts?lane=third_party` filters history to one lane; without `lane`, it returns every lane.

History also accepts `status`, `limit`, `before` (an opaque pagination cursor), and `since_unix_secs` (non-negative integer Unix seconds). The time filter includes attempts at or after the supplied second and combines with the other filters before pagination. Keep the same `since_unix_secs` when following `next_cursor`; omit it for all-time history. A negative value returns `400 invalid_warmup_since`.

The upstream's `status.last_warmup_at_unix_secs` is the time any lane last succeeded.

A Gemini 2xx response is not by itself proof that the quota window started: cc-lb verifies the lane with a post-request quota poll only when the response arrives early enough to finish within the request budget. A verified start records the real reset; a still-unused target records `permanent_failure` / `window_not_started` without updating `last_warmup_at_unix_secs`. Poll failures and inconclusive samples retain the normal response-based result.

## What you'll see

The warm-up system logs its activity using tracing events. All events use the `warmup` target. You can monitor these logs to track the lifecycle of each warm-up cycle.

- **dispatch_start**: The replica started sending the warm-up request to the provider.
  - Fields: `upstream_id`, `action = "dispatch_start"`
- **dispatch_result**: The warm-up request completed, and the replica classified the response.
  - Fields: `upstream_id`, `action = "dispatch_result"`, `status`, `outcome`
- **cycle_key_written**: The replica successfully wrote the new cycle key to the database, marking the cycle complete.
  - Fields: `upstream_id`, `action = "cycle_key_written"`, `cycle_key`
- **cycle_abandoned**: The warm-up cycle was abandoned, either because of missing observations or a permanent failure.
  - Fields: `upstream_id`, `reason`, `error` (optional)

## Quota-aware scheduling

Warm-up evaluates each provider's reported target windows independently. Weekly-only accounts have no five-hour target and never use a five-hour cadence. Warm-up ignores explicitly absent targets. It sends a request when any fresh target is idle. Otherwise, a known active target skips the request until the earliest known reset, even when another target is stale or missing. If no target is known active, unknown samples allow the normal warm-up request. When no target provides a known future reset, the all-target fallback is seven days for weekly-only accounts; the five-hour fallback applies only to accounts with a reported five-hour target. All scheduled evaluations retain the post-reset guard and stable jitter.

For OpenAI and Gemini, a zero-utilization rolling window whose reset is at least one window duration minus 60 seconds after observation is idle.

After a successful request, each response-present window supersedes its older cached snapshot, including when the response omits a future reset. For targets not reported by that response, the scheduler uses fresh snapshot resets. It selects the earliest known future reset, bounded by the shortest present window's normal cadence when any target still has no known future reset: five hours for accounts with a five-hour target, or seven days for weekly-only accounts.

Presence follows the latest selected sample kind, not its age: an `Absent` sample remains absent after its freshness interval expires, so an older stale five-hour sample cannot restore the five-hour cadence. A newer actual sample or a window reported by the successful response establishes presence again. `Unobserved` targets and `Stale` actual samples remain distinct unknown states, not evidence of structural absence; without an explicit `Absent` sample, their cadence remains conservative. Missing response headers alone never establish absence.

If the local usage cache or a warm-up response shows a fresh weekly window is exhausted, the attempt is skipped as `SevenDayQuotaExhausted` instead. This includes Anthropic's shared and model-scoped weekly limits, OpenAI's `7d`, Gemini's `gemini_7d`, and `third_party_7d` for the Claude/GPT-OSS lane. Each lane checks only its own weekly window. That skip records the reset cycle key so operators can tell the account is quota-blocked rather than merely already warm.

For Gemini lanes, if every target window of the lane is reported `Absent`, nothing is sent. The attempt is skipped as `quota_group_unavailable` and the lane re-checks after five hours. Anthropic and OpenAI lanes keep the behavior above.

Reset-based jobs run at `reset + 30..59s`. The primary lane uses the idempotency key `adaptive:warmup:{upstream_id}:{reset}`, and immediate bootstrap jobs use `adaptive:warmup:{upstream_id}:bootstrap:{seed}`. The `third_party` lane uses `adaptive:warmup_third_party:{upstream_id}:{reset}` and `adaptive:warmup_third_party:{upstream_id}:bootstrap:{seed}`. The guard lets the provider roll the window; stable jitter spreads requests across upstreams. Weekly exhaustion never marks an upstream successfully warmed. Anthropic accounts that report a five-hour window retain their five-hour reset cadence, and also receive a request if the weekly window is idle.

After each successful OAuth usage poll and on each watchdog tick, cc-lb reconciles each lane's scheduled warm-up task against the latest observed quota windows so unannounced or early provider resets (including OpenAI and Gemini rolling or reset-less idle windows) and shifted active windows do not stay stranded behind an older future task. When a lane shows an unstarted target window and no active or imminent task is already present, cc-lb atomically replaces stale unstarted `Pending` tasks with an immediate reconcile task (waiting 120 seconds after any dispatched or successful attempt so post-warm-up rolling readings settle, respecting `window_not_started` parks and same-revision permanent failures, and halting repeated expedites after two consecutive dispatched successes within five hours leave the window unstarted). This reconciliation leaves a task that is due within 120 seconds, or already overdue, in place: the task records its own cycle, for example as `window_already_active` when the provider opened the window by itself, and then schedules the next one. When a lane instead shows an active or weekly-exhausted future reset whose scheduled task drifts by more than 60 seconds, cc-lb replaces stale unstarted `Pending` tasks with the task for that reset. Manual `fire-now` successes, warm-up toggles, OAuth reconnects, and upstream soft-deletes also replace or cancel stale unstarted `Pending` warm-up tasks for the affected lane(s).

The watchdog still checks each lane separately and seeds a bootstrap job when no active task remains (including when the only remaining task is dead-lettered at `Failed` max attempts or `Killed`). After the provider refuses a warm-up, or it fails permanently in another way, the lane waits five hours, or until a window opened by other requests resets. The watchdog therefore does not send it again on its next tick. Reconnecting the account warms it at once. An inactive Muse plan is not warmed; the lane checks again after five hours. An active Gemini job never hides a missing Claude/GPT-OSS job. It seeds the `third_party` lane only for Gemini upstreams that have warm-up enabled and a credential that decrypts to the `antigravity` profile.

### Shared usage and reset-coupon observations

For Anthropic, the OAuth usage poll requests `/api/oauth/usage?cedar_ember=1` once per upstream. The same response supplies quota windows, extra usage, and reset-coupon status. It does not send `skip_spend=1`, so the existing extra-usage collection is retained. OpenAI polling collects banked reset-credit inventory separately from usage-credit balances. Neither observation implies Gemini coupon support.

`GET /admin/v1/upstreams/limit-resets` and `GET /admin/v1/upstreams/{id}/limit-resets` read cached observations without contacting providers. Anthropic polling resolves account identity once per credential version when coupon data is present; subsequent polls reuse it. Before the first observation, after credential replacement, or when the observation is stale or claim-fenced, the API does not advertise a usable coupon.

Grant scope and provider eligibility are separate facts. Anthropic grants preserve raw `type`, `gives_back_weekly`, and `unavailable_reason` alongside exact normalized `clears` names. The observed `type: "full"` with `gives_back_weekly: true` is a Fable usage reset, not an all-weekly reset: it restores weekly usage spent on Fable, leaves other models' weekly consumption unchanged, clears `7d_overage_included` (`7d_fable`), and refills a five-hour window when the account has one. It preserves the weekly schedule. `7d_overage_included` maps 1:1 to `7d_fable` (`Weekly (Fable)`, matching `anthropic-ratelimit-unified-7d_oi-*`), so weekly and Fable resets declaring it reset `Weekly (Fable)` to `0%`; no numeric rebate is projected for shared `7d`, while `Weekly (Fable) > 0%` proves positive Fable consumption can be returned from `Weekly` and `Weekly (Fable) = 0%` means there is no Fable usage to restore. OpenAI reset types and plan-support flags remain provider facts. The dialog describes `codex_rate_limits` as the main Codex allowance and reports plan support separately; it does not infer plan windows from a title or support flag. See [Subscription limit resets](./runtime-management.md#subscription-limit-resets) for plan guidance.

Claims verify the live account identity and send one provider POST for the selected grant or credit. A durable, atomically acquired fence prevents overlapping claims while work is in flight. Settlement advances the epoch after every outcome, including unknown outcomes, invalidating older snapshots. After successful terminal `reset` or `already_used` results, the handler awaits a direct usage read for that upstream and publishes the observation to the serving replica's routing cache; it does not enqueue a detached post-claim cron job. For Anthropic OAuth upstreams, if `/api/oauth/usage` responds with HTTP `429`, cc-lb records `429` in `oauth_usage_poll_cursors` and falls back to an inline `/v1/messages` lightweight probe (without recording `warmup_attempts`), persisting real `anthropic-ratelimit-unified-*` main quota headers under the same generation and reset-epoch fence. The response separates the reset result from `usage_refresh` (`refreshed`, `failed`, or `not_applicable`) and nullable `windows_reset`. `not_applicable` means the upstream is no longer eligible for usage polling; an unavailable refresh integration or empty/failed fallback probe is a failure. Refresh failure neither redeems again nor assumes zero usage. Subsequent warm-up scheduling uses observed reset times, which the provider may change.

A durable fence remains pending only while a claim is in flight or settlement fails, not merely because the provider outcome is unknown. A poll may recover an unresolved fence after five minutes by fetching new provider state; recovery never repeats the claim POST. The browser's local pending marker separately suppresses resubmission after an uncertain outcome. Peer quota caches still converge asynchronously.

## Multi-replica notes

Warm-up is implemented as an Apalis entity job (`UpstreamWarmupJob`), one job per upstream and lane. Cross-replica coordination no longer depends on per-upstream scheduling columns.

Cross-replica safety is guaranteed by two layers:
1. **Apalis claim uniqueness**: Only one worker replica can claim and execute a given `UpstreamWarmupJob` at a time.
2. **Apalis idempotency key uniqueness**: The Jobs table enforces one row per `(job_type, idempotency_key)`, so a completed warm-up cycle key cannot be re-enqueued with the same key.

A crash between dispatch and the database write can cause one extra provider request. This at-least-once cost is accepted.

## Cost

Each warm-up consumes provider quota. Anthropic and Gemini cap output at one token; OpenAI uses a minimal streamed Codex request. A Gemini upstream on the `antigravity` profile warms both lanes, each on its own schedule. Frequency follows each lane's reported window resets, or the full-window fallback described above when no reset is available.

## Wave-0 outcomes

Initial testing validated the warm-up configuration. The table below lists the verified outcomes:

| Outcome | Value |
|---|---|
| **A1 Model** | `claude-haiku-4-5-20251001` |
| **A2 Branch** | `wait-for-observation` |
| **A5 Estimator Note** | `PASS, cadence=60s sustained (sliding window 5 reqs/300s per token, measured against /api/oauth/usage), hint-required=NO, enforced by PollScheduleEstimator in poll_schedule_estimator.rs` |

## Limitations

The warm-up system has the following limitations:

- No API-key upstream support.
- No `xai_oauth` scheduled warm-up: Grok subscriptions use billing-period quotas (`xai_weekly`/`xai_monthly`) rather than verified rolling windows.
- Muse warm-up is unverified against Meta: cc-lb reports `window_not_started` if its request does not open a window.
- No per-account deduplication: multiple upstream rows backing the same provider account warm independently.
- No automatic SKU rotation.
- No direct custom-payload setting; request customization uses the provider's shape plugin.
