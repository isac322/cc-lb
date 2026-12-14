# RFC-0003: Principal-scoped prompt-cache keep-alive

- Feature Name: `prompt-cache-keepalive`
- Start Date: 2026-07-06
- Status: Draft — implementation in progress.
- Related PRs: (to be filled)
- Related ADRs: [0004 — Keep-alive scheduler and dispatch strategy](../adr/0004-cache-keepalive-scheduler.md)
- Source: <https://platform.claude.com/docs/en/build-with-claude/prompt-caching>.
- Retrieved: 2026-07-27.

## Summary

Add an opt-in, per-principal feature that keeps Anthropic prompt-cache entries
warm across long-running agent turns. When enabled, cc-lb tracks each cache-
using session by `thread_id`, classifies every completed response as "the
agent is still executing tools" vs "waiting for the human user", and — for
the former — schedules a synthetic `max_tokens: 0` request against the same
upstream shortly before the cache TTL expires. A cache hit refreshes the full
TTL, and the refresh itself has no extra charge, so a single successful
keep-alive extends the window; misses tear the session down. Nothing runs
for principals without the config, and nothing runs for requests without a
`cache_control` breakpoint.

## Motivation

Anthropic prompt caching has two TTL modes: `"5m"` (default since 2026-03-06)
and `"1h"`. Cache hits refresh the TTL back to its full duration, and that
refresh adds no charge beyond the cache read itself. Cache misses force
cc-lb operators to pay the entire prefix cost again. In real agent workflows
we routinely observe:

- Bash / test / build tool calls that block for 3–20 minutes,
- Human review pauses that exceed the 5 m default but stay well under 1 h,
- Interactive planning sessions where the agent is doing multi-turn
  reasoning and the human is not responding for ~ tens of minutes.

Every such gap that crosses the TTL boundary evicts the shared system prompt
+ tool-catalogue prefix (typically 8k–40k tokens) and forces a full rewrite
Long-running sessions can incur repeated rewrite cost when the cache window expires, increasing per-request latency and quota consumption.

An automated keep-alive that fires only while the agent is provably still
in-turn eliminates most of these rewrites without generating a cache-miss
storm during idle nights.

## Design goals

1. **Off by default.** Zero behavior change for principals that do not opt
   in. Zero behavior change for requests that do not carry `cache_control`.
2. **No cross-principal contention.** Per-principal config, per-principal
   metrics labels, per-principal budget caps.
3. **Cheap when idle.** Session state is in-memory, per-replica, sized by
   active sessions only. No DB persistence, no cross-replica coordination.
4. **Bounded cost.** Every session has a `max_refreshes` cap and a
   `max_total_duration` wall-clock cap. New real requests always cancel
   pending keep-alives.
5. **Never break the request path.** Snapshot capture and scheduling MUST
   be side-effect-free with respect to the response the client sees.
   Errors log and drop the session, never propagate.
6. **Fail closed on ambiguity.** When the classifier cannot decide, the
   current release does *not* fire a keep-alive. The LLM judge config is
   reserved for a future implementation and is rejected while unimplemented.

## Non-goals

- Sub-second scheduling precision. Slop of ~ 30 s (before the 5 m boundary)
  is fine because Anthropic warms the cache on any read that lands inside
  the window.
- Multi-provider keep-alive. Bedrock, Vertex, and OpenRouter are out of
  scope for v1 — see the "Provider gating" section below.
- Coordination across replicas. If a session's requests are load-balanced
  across two cc-lb replicas we accept that both replicas may independently
  schedule a keep-alive — the second one just observes a cache hit and is
  cheap.

## Architecture

### Component overview

```
                              ┌──────────────────────────┐
   real /v1/messages ─────►   │       Lifecycle          │  ─────► client
                              │  ┌────────────────────┐  │
                              │  │ shape → sign →     │  │
                              │  │ dispatch → decode  │  │
                              │  └─────────┬──────────┘  │
                              └────────────┼─────────────┘
                              hook: after shape / before sign
                                           │
                          (capture RequestSnapshot: url, method,
                           headers, shaped body Bytes, upstream_id, ttl)
                                           │
                              ┌────────────▼─────────────┐
                              │      Cache-keepalive     │
                              │      module              │
                              │                          │
                              │ ┌────────┐  ┌─────────┐  │
                              │ │Session │  │Classi-  │  │
                              │ │Key     │  │fier     │  │
                              │ └────┬───┘  └────┬────┘  │
                              │      │           │       │
                              │      ▼           ▼       │
                              │ ┌─────────────────────┐  │
                              │ │  KeepaliveScheduler │  │
                              │ │  DashMap<Session,   │  │
                              │ │     SessionEntry>   │  │
                              │ └──────────┬──────────┘  │
                              │            ▼             │
                              │ ┌─────────────────────┐  │
                              │ │  KeepaliveDispatcher│  │
                              │ │  (Anthropic HTTP    │  │
                              │ │   POST max_tokens:0)│  │
                              │ └─────────────────────┘  │
                              └──────────────────────────┘
```

### Session identity — `SessionKey`

Sessions are keyed by `(principal_id, session_id)`:

- Preferred: `session_id = thread_id` from one of these client headers, in
  order — `x-claude-code-session-id`, `x-claude-session-id`,
  `x-session-affinity`, `x-session-id`. (These are the same headers WRH
  already uses for replica affinity, so the keep-alive session naturally
  hashes to the same replica as the real traffic.)
- Subagent isolation: when `x-claude-code-agent-id` is present and is not
  empty or `main`, the key is `(principal_id, thread_id, agent_id)`. This
  prevents a Claude Code subagent from sharing the main agent's keep-alive
  session.
- Fallback: `session_id` is the first cache breakpoint's v3 prefix key from
  request cache metadata.

Principals without one of these headers and without a cache breakpoint have
no session identity and are silently skipped.

### Request snapshot — `RequestSnapshot`

Captured *after* `shape_request` (so plugin-injected system/messages are
included) and *before* `sign_request` (so we do not persist stale
credentials). Content:

- `url: Url` — final upstream URL,
- `method: Method` — always POST for `/v1/messages`,
- `headers: HeaderMap` — client headers minus hop-by-hop,
- `body: Bytes` — shaped body (validated as JSON object; rejected if
  larger than `snapshot_max_bytes`, default 8 MiB),
- `upstream_id: Uuid` — so the scheduler can re-fetch a fresh signer at
  fire time,
- `ttl: CacheTtl` — the shortest protected Anthropic breakpoint lifetime,
  `Ttl5m` or `Ttl1h`; mixed 1h system and 5m message prefixes use the 5m cadence.

When top-level automatic `cache_control` is absent, snapshot shaping trims
uncached trailing messages and content blocks after the last explicit
breakpoint. An assistant breakpoint preserves the following user
`tool_result` message when present; otherwise the snapshot ends with a minimal
user continuation. If the only explicit breakpoint is in `system` or `tools`,
uncached multi-turn history is replaced with a minimal user turn.

`build_keepalive_body()` produces the fire-time body with `max_tokens = 0`, removes `stream`, and trims uncached trailing messages after the last explicit `cache_control` breakpoint. It preserves `thinking`, `output_config`, and `tool_choice` unchanged from the captured request so renewals hit the same prompt-cache entry as follow-up requests.

Before snapshot capture or response classification, live requests with `thinking.type == "enabled"`, any `output_config.format` field, or `tool_choice.type` equal to `"tool"` or `"any"` are excluded: Anthropic [rejects these combinations with `max_tokens: 0`](https://platform.claude.com/docs/en/build-with-claude/prompt-caching#limitations). Each exclusion records a durable `not_tracked` decision with reason `zero-token renewal unsupported: enabled thinking`, `zero-token renewal unsupported: structured output`, or `zero-token renewal unsupported: forced tool_choice`, respectively. No session or renewal job is created. If the latest completed turn switches an active session to an incompatible request, the existing generation-fenced cancellation path terminates it as `cancelled`; previously queued generations become stale no-ops. Adaptive thinking, effort without a format, and automatic tool choice remain eligible. `stream: true` alone is not an exclusion because renewal shaping removes it.

Eligibility uses the upstream-shaped body that will be captured and replayed, including changes made by shape plugins. The detached completion task reuses the already-parsed downstream JSON when the body bytes are unchanged; only a changed shaped body requires a new `sonic-rs` parse.

### Classifier — `HeuristicClassifier`

Applied on the *response* body of every real completed request. Returns
`UserTurn`, `AgentInTurn`, or `Ambiguous`. See ADR 0004 for the full
mapping table. Key rules:

- A response with `stop_reason == "compaction"` or any top-level
  `content` block of type `compaction` is a **UserTurn** boundary. The
  pre-response request snapshot is obsolete, so the existing generation-fenced
  cancellation path retires it without scheduling a renewal. This applies
  even when the current request has no cache breakpoint, and regardless of the
  final stop reason, including a continuation with `tool_use`.
- Ordinary responses without a cache breakpoint remain outside keep-alive
  completion sequencing; they do not enqueue, cancel, or supersede a pending
  cache-bearing completion. The compaction boundary is the deliberate
  response-derived exception.
- `stop_reason == "pause_turn"` without a compaction block → **AgentInTurn**.
- `stop_reason == "refusal"` or `"model_context_window_exceeded"` →
  **UserTurn**.
- `tool_use` with only wait-for-user tools
  (`attempt_completion`, `ExitPlanMode`, `SubagentHandback`, `EndConversation`,
  `ask_followup_question`, `ask`, …) or
  only `server_tool_use` → **UserTurn**.
- `stop_reason == "end_turn"` → **UserTurn** (unless
  `treat_end_turn_as_ambiguous` opts in). No tool is executing for this stop
  reason, even when completion tools are defined in the request.
- `stop_reason == "max_tokens" | "stop_sequence"` → **Ambiguous**.

`Ambiguous` responses behave like `UserTurn` in this release (fail-safe:
prefer eviction over paying for a wasted refresh). The admin API explicitly
rejects non-null `cache_keepalive.classifier.llm_judge` payloads
(`400 unsupported_cache_keepalive_llm_judge`); the unimplemented
`llm_judge: Option<LlmJudgeConfig>` field has been removed from the runtime
`ClassifierConfig` Rust struct (historical design below).

### Scheduler — `KeepaliveScheduler`

Single per-replica `Arc<KeepaliveScheduler>`. State:

```rust
DashMap<SessionKey, SessionEntry {
    generation: u64,
    refresh_count: u32,
    first_scheduled_at: Instant,
    snapshot: Arc<RequestSnapshot>,
    params: ScheduleParams,
    cancel_tx: Option<oneshot::Sender<()>>,
    principal_name: Arc<str>,
}>
```

`schedule_or_replace` atomically bumps `generation`, cancels the previous
`cancel_tx`, resets counters, records `active_sessions` metric, and spawns
a `tokio::select! { sleep(delay), cancel_rx }` task. On fire the task
re-locks the entry, checks the generation matches (race guard: the sleep
completed while a cancel was already queued but not yet delivered), and
dispatches. On `CacheHit` it re-installs the same entry with counters
preserved and a fresh cancel channel; on `CacheMiss` or dispatch error it
cancels the session (`UpstreamGone`).

Existing timing behavior anchors each refresh window to response start.
`cache_anchor_at.elapsed()` is carried as `cache_anchor_age` into
`ScheduleParams::from_cache_anchor_age`, which subtracts that age from the
configured refresh delay rather than starting a full new window after body
collection.

The durable dispatcher checks refresh and wall-clock caps before sending.
A job whose scheduled time or actual dispatch time reaches
`first_scheduled_at + max_total_duration_secs` terminates as `max_duration`
without an HTTP request. Post-dispatch cap checks remain as a second guard.
Retained turns, request events, and evidence use a cycle-scoped source identity
`keepalive-v2:<session_key_hash>:<cycle_id>:<generation>`, independent of session-row retention and disjoint from legacy identities, including NULL-cycle sessions.

`cancel(key, reason)` removes the entry, closes the channel, records the
cancellation reason, and updates the `active_sessions` gauge.

`shutdown()` cancels every entry with `reason=Shutdown` and is wired via
`SignalHandle::add_shutdown_hook`.

### Dispatcher — `KeepaliveDispatcher`

An `#[async_trait]` object that owns the machinery needed to (1) look up
the upstream by `snapshot.upstream_id`, (2) get a fresh signer via the
existing signer factory, (3) rebuild + sign the request with the
`build_keepalive_body()` payload, (4) POST it to Anthropic, (5) parse the
JSON response to classify hit/miss/error. The interface is minimal:

```rust
#[async_trait]
pub trait KeepaliveDispatcher: Send + Sync + 'static {
    async fn dispatch(&self, snapshot: &RequestSnapshot) -> DispatchOutcome;
}

pub enum DispatchOutcome { CacheHit, CacheMiss, Error(String) }
```

An Anthropic renewal is a clean hit only when `cache_read_input_tokens > 0`
and canonical `cache_creation_input_tokens == 0`. A positive read alongside
creation means only part of the protected prefix survived; it terminates as
`cache_miss` and retains all paid usage. Explicit minimal continuations add no
cache-controlled content, while automatic-cache snapshots replay unchanged
input, so the rule needs no token tolerance or deployment-specific threshold.

### Storage schema

`PrincipalRecord.cache_keepalive: Option<CacheKeepaliveConfig>`, with
migrations `0038_principals_cache_keepalive.sql` (sqlite, TEXT column) and
`0069_principals_cache_keepalive.sql` (postgres, JSONB column). `Option`
means `None` for legacy rows and for new principals that omit the field.

### Provider gating

v1 fires keep-alives only against direct Anthropic OAuth upstreams.
`AnthropicApiKey` is disabled until storage-backed keep-alive signing lands;
downstream proxy keys are never replayed to Anthropic. Other providers are
skipped at fire time:

- **Bedrock, Vertex, OpenRouter:** `max_tokens: 0` schema behavior is
  untested / disallowed. OpenRouter's schema requires `max_tokens >= 1`.
  We do not attempt the request.
- **Message Batches:** `max_tokens: 0` is rejected inside a batch. The
  keep-alive dispatcher sends only standalone Messages API requests and
  never attempts batch pre-warming.
- **Detection point:** the upstream record's `kind` is inspected in the
  dispatcher; unsupported upstreams return a dispatch error and the session
  is cancelled with `reason=UpstreamGone`.

## Configuration

`CacheKeepaliveConfig` on the principal (all fields have documented defaults;
config surface is JSON persisted through the admin API):

- `enabled: bool` (default `false`; when `false` the whole feature short-
  circuits — no snapshot, no schedule, no classify).
- `refresh_lead_time_5m_secs: u32` (default `30`) — fire at TTL − lead.
- `refresh_lead_time_1h_secs: u32` (default `300`).
- `max_refreshes_per_session: u32` (default `4`, amended 2026-11-12 from `12`):
  hard cap; then the session self-cancels with `reason=MaxRefreshes`.
- `max_total_duration_secs: u64` (default `14400` = 4 h) — wall-clock cap.
- `snapshot_max_bytes: u32` (default `8388608` = 8 MiB) — snapshot rejected
  if the shaped and trimmed body exceeds this.
- `min_cache_tokens: u64` (default `10000`) — an `AgentInTurn` response must
  report at least this many cached input tokens before a renewal is scheduled.
- `classifier: ClassifierConfig`
  - `extra_wait_for_user_tools: Vec<String>` (default `[]`).
  - `treat_end_turn_as_ambiguous: bool` (default `false`).
  - *(Historical RFC field)* `llm_judge: Option<LlmJudgeConfig>` was specified
    as `None` by default; `LlmJudgeConfig` and the `ClassifierConfig.llm_judge`
    struct field were removed in cleanup, while the admin API still rejects
    non-null `cache_keepalive.classifier.llm_judge` payloads
    (`400 unsupported_cache_keepalive_llm_judge`).

The original RFC placed `cache_keepalive` on principal create and PATCH.
The current API uses `PUT /admin/v1/principals/{id}/cache-keepalive` with
`If-Match`; `GET /admin/v1/principals/{id}` returns the stored settings.
See the [operator runbook](../cache-keepalive-operator.md#runbook-enable-for-a-principal).

## Observability

Prometheus metrics:
- `cc_lb_cache_keepalive_cancel_errors_total`
- `cc_lb_cache_keepalive_dispatch_skipped_total{reason}`
- `cc_lb_cache_keepalive_cancelled_total{principal_id, reason}`
- `cc_lb_cache_keepalive_follow_up_rejected_total{reason}` — evidence-writer
  rejections: `no_matching_renewal_prefix`, `outside_ttl`, `not_first_in_cycle`.

The existing off-path request diagnostics retain up to 32 candidate prefix
hashes and their block positions. Rejection instrumentation reuses fetched
evidence; it adds no request-path parsing, query, lock, or await.
Real-request cancellation persists its specific nullable `cancel_reason`;
legacy rows retain no inferred cause.

Existing per-request `cache_read_input_tokens` telemetry naturally
reflects success without new event schema.

## Risks & mitigations

1. **Body size blowup.** Snapshots hold `Bytes` for every active session.
   Mitigation: message trimming plus the `snapshot_max_bytes` cap (default
   8 MiB) rejects pathologically large requests; DashMap size tracked by the
   `active_sessions` gauge with an operator alert.
2. **Concurrent-write cache misses.** Two real requests with the same
   prefix but fresh cache writes can race; a keep-alive fired during the
   race may see a miss and drop the session. Mitigation: session re-
   establishes automatically on the next real successful request.
3. **Classifier drift.** New Anthropic clients may adopt tool names we do
   not know. Mitigation: `extra_wait_for_user_tools` is per-principal,
   plus `treat_end_turn_as_ambiguous` for future judge-backed principals.
4. **Unimplemented LLM judge.** Mitigation: the admin API explicitly rejects
   non-null `cache_keepalive.classifier.llm_judge` JSON payloads, the unused
   `LlmJudgeConfig` / `ClassifierConfig.llm_judge` Rust fields were removed in
   cleanup, and any legacy stored value fails closed as `UserTurn`.
5. **Race between cancel and fire.** Guarded by the generation counter:
   the scheduled task re-locks the entry and returns without dispatching
   if generations no longer match.
6. **Signer drift.** Snapshot captures body only; the dispatcher fetches
   the current signer from the factory at fire time. OAuth refresh
   continues to work as normal.

## Alternatives considered

1. **apalis-managed jobs.** Rejected — the required cancel-by-key API is
   backend-specific, and cc-lb already carries a custom `idempotency_key`
   migration to work around apalis's upsert gap. See ADR 0004.
2. **Server-side cache extension without a fake request.** Not offered
   by Anthropic today; only cache *reads* refresh the TTL.
3. **Client-driven keep-alive.** Would require every agent framework to
   ship extension code and cannot use OAuth-scoped subscriptions.
4. **Dummy 1-token generation.** Wastes at least 1 output token per
   refresh, generates measurable inference cost, and cannot be marked
   safely as a probe. `max_tokens: 0` is documented and free.

## Rollout

- **Phase 0 (default off):** ship code with the feature disabled at the
  principal level. Existing database principals remain unchanged.
- **Phase 1 (internal opt-in):** enable on a single test principal in
  staging with `max_refreshes = 2, max_total_duration = 600s`. Verify
  metrics and log output.
- **Phase 2 (canary):** enable on one isolated principal with defaults. Watch `fired_total{result=miss}` and `cancelled_total{reason}` distributions for a week.
- **Phase 3 (documentation):** publish `docs/cache-keepalive-operator.md`
  and add a dashboard row alongside the existing warm-up dashboards.

## Unresolved questions

- Do we want a shorter default `max_total_duration` for principals whose
  workload is bursty (single-shot completions dominated)? Deferred until
  after production canary data lands.
- Should the future LLM judge default to Anthropic Haiku for the
  `same-vendor-cheap-model` argument, or default off? Current release removes the
  unimplemented `ClassifierConfig.llm_judge` struct field and explicitly rejects
  non-null `cache_keepalive.classifier.llm_judge` payloads at the admin API.
