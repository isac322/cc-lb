# ADR 0008 — Lazy prompt-cache analysis and indexed content-block matching

- Status: Accepted
- Date: 2026-07-10
- Amends: ADR 0007 (v3 content-block prompt-cache routing). This ADR keeps ADR 0007's routing *semantics* unchanged (flatten order, 20-block lookback, longest content-block prefix wins, cache-positive WRH keying, aggregate-only provider calibration). It changes only the internal *mechanics* — how the analysis is computed, how matches are found, and the hash primitive — for performance and correctness.
- Related: ADR 0002 (JSON library strategy), ADR 0007 (v3 content-block prompt-cache routing).
- Source: <https://platform.claude.com/docs/en/build-with-claude/prompt-caching>.
- Retrieved: 2026-07-27.

## Context

Recent production requests spend 30+ seconds in `proxy_setup_ms` with every recorded component timer at or near zero. Direct measurement isolated the cause to prompt-cache request analysis, not database, auth, routing, signing, limits, or plugins.

### Runtime evidence

- Live `request_events_v1`: outliers spent `proxy_setup_ms` in the 36,324–39,994 ms range, while the same requests recorded `auth_ms=0`, `route_ms=0`, `sign_ms=0`, `limit_reserve_ms=0`, `bulkhead_wait_ms=0` and `shape_ms` in the hundreds of ms. The 30+ seconds is charged to setup but to none of the component stages.
- The slow requests carried ~245–259 messages and predicted cache reads above 500k tokens; the process ran at ~94% CPU with accumulated time on Tokio workers (SQLite workers were idle by comparison), i.e. the setup is CPU-bound, not I/O- or lock-bound.
- Toggle proof at constant total payload (128 KiB): one content block took 181–183 ms; splitting the *same bytes* into 128 blocks took 8.7–16.2 s across two runs. Block count, not byte count, drives the cost.

### The primary defect — quadratic cumulative tokenization

`crates/cc-lb-engine/src/prompt_cache_simulator.rs::prefix_token_counts` grows a prefix vector one block at a time and, on every block, re-serializes the *entire accumulated prefix* to JSON and re-tokenizes it from scratch with `PrefixTokenizer::global().count_tokens` (tiktoken, `local_tiktoken_v1`). For N similarly sized blocks this retokenizes prefixes 1..N — effectively `O(N × total_body_bytes)`, quadratic for a request whose blocks grow with the conversation.

This runs inside `analyze_v3_prompt_cache`, invoked once per request via `request_cache_metadata_from_value` at `lifecycle.rs:3518`. That call sits at `lifecycle.rs:1237`, *before* `auth_start` (`lifecycle.rs:1279`), so its cost lands only in `proxy_setup_ms` (`dispatch_started - started`, `lifecycle.rs:1688`) and in no component timer — exactly matching the observed pattern. It is also **unconditional**: it runs for every request with a valid JSON body to populate `ParseCompleted` telemetry, even when prompt-cache routing (`prompt_cache_shadow.enabled` + an observation cache) is disabled.

### Secondary defects (correctness and scaling)

1. **Eager 20-prefix materialization.** For each breakpoint, `analyze_v3_prompt_cache` builds a full `lookback_prefixes` vector (`prompt_cache_simulator.rs:323`) with a `prefix_token_count` on every one of the ≤20 candidates. Only the single matched candidate is ever priced, so up to 19 of every 20 token counts are computed and never used.
2. **Match selection by token count, not structure.** `build_cache_score` (`lifecycle.rs:218-233`) picks the "longest" match by `prefix_token_count` descending. ADR 0007 defines the winner as the longest *content-block position* (`N..N-19`). Token estimates are not a sound ordering key: BPE merges and JSON framing make cumulative estimates non-strictly-monotonic, so the token-max rule can disagree with the structural rule.
3. **Read-time `warm_set_cap` truncation.** `snapshot_for_upstream` (`crates/cc-lb-server/src/prompt_cache_observation_cache.rs:173-214`) scans all of an upstream's entries, sorts by recency, and truncates to `warm_set_cap` (default 32). Recency is not Anthropic's longest-prefix rule, so the true longest match can be truncated away when more than 32 entries are live.
4. **Observation refresh keyed to explicit breakpoints only.** `prompt_cache_observation_context` (`lifecycle.rs:1597`, `540-567`) snapshots only the explicit breakpoint hashes, and `decode_prompt_cache_observations_pure` (`lifecycle.rs:569-656`) matches only those. A cache hit at a non-breakpoint lookback position `N-k` therefore cannot refresh the entry that actually matched, so a warm prefix can be allowed to expire while it is still being read.

### The hash chain is already linear (and stays a forward chain)

Prefix keys are a forward hash chain `H_n = SHA256(tag || H_{n-1} || block_digest_n)` seeded from the canonical model (`prompt_cache_simulator.rs:12-17`, `79-94`, `281-299`). Each block does one constant-size (~85-byte) chaining hash plus one hash of its own content; the whole chain is `O(total_bytes)` computed once, and every prefix key `H_1..H_N` is stored in the `keys` vector. Backward lookback is therefore *array indexing into stored keys* (`lookback_keys`, `100-110`), not re-hashing and not hash "subtraction" (which is impossible for a one-way hash and unnecessary here). Hashing is not the bottleneck. We nonetheless replace SHA-256 with BLAKE3 (below) because it is free to do so, faster, and already a workspace dependency.

## Decision

Separate prompt-cache request analysis into two independent axes, and fix the matching/observation defects while preserving ADR 0007 semantics.

### Axis 1 — Structural analysis and hash-walk matching (cheap, eager)

Structural analysis performs **no tokenization**:

1. Flatten the request once into prefix-significant blocks in `tools → system → messages` order. Direct breakpoint eligibility remains separate from prefix participation; schema 5 includes thinking, redacted_thinking, and tool_reference blocks even though they are not direct breakpoint targets.
2. Compute each block's digest once and extend the forward hash chain once (`O(total_bytes)`), storing every prefix key.
3. For each resolved breakpoint, explicit or automatic, record its structural lookback candidates as `(prefix_key, content_block_index, lookback_distance, requested_ttl, breakpoint_membership)` — keys and indices only, **no token counts**.

**Breakpoint cap (DoS guard).** Anthropic accepts at most four total breakpoints per request. Block-level markers may occupy all four only when top-level automatic caching is absent; a request-level `cache_control` consumes one slot, leaving at most three explicit markers. Structural analysis counts both activation forms before flattening and returns **no blocks and no breakpoints** for an over-limit request (cache-ineligible; the original request bytes are forwarded as-is for the provider to reject) before cloning, digest serialization, hash-chain construction, or tokenization. `MAX_EXPLICIT_BREAKPOINTS = 4` remains the absolute provider slot ceiling and is checked after structural collection as a correctness backstop; it must not be interpreted as four block-level slots in addition to automatic caching.

Matching is a hash walk over stored keys with early stop:

- Merge every breakpoint's candidates globally by `(prefix_key, content_block_index)`, retaining every membership, and order the resulting prefix groups by `content_block_index` descending.
- For each group, union the TTL classes eligible through all memberships, perform one `O(1)` point lookup, and select the greatest-expiry entry in that union. **Stop at the first prefix group with a hit** — that first hit is, by construction, the longest content-block prefix.
- Preserve every candidate's full membership set: a single deduplicated prefix key that appears in two breakpoints' windows with different TTLs must retain both memberships, because TTL eligibility is asymmetric (a 5m request accepts a 1h or 5m entry; a 1h request requires a 1h entry — `prompt_cache_observation_cache.rs:429-433`). Deduplication must not collapse a prefix to a single TTL or a single anchor.
- **Same-key selection and attribution.** When one prefix key has multiple stored entries (5m and 1h), select the entry with the **greatest expiry** among those that satisfy some eligible membership (preserving the current `warm_entry_for` max-expiry rule, `lifecycle.rs:212`). Attribute the trace only to a membership whose requested TTL the selected entry actually satisfies — never to the shortest-lookback membership if that membership's TTL is ineligible (e.g. a 1h membership when only a 5m entry exists). Ineligible memberships do not produce a hit.

The 20-block window is thus a *hashing/matching* concern (≤20 `O(1)` lookups per breakpoint per upstream, microseconds), fully decoupled from tokenization.

### Axis 2 — Selective tokenization (expensive, lazy, minimized)

Tokenize only the indices that are actually priced, after matching is known:

- The set of indices to tokenize = the resolved breakpoint indices (at most four total) ∪ the unique matched indices across all candidate upstreams.
- Candidate construction is explicitly **two-phase**: (1) match every upstream structurally and collect the selected indices; (2) tokenize the union once, memoized by content-block index, then price each upstream. No upstream tokenizes in isolation.
- **Reuse persisted estimates.** A matched warm entry already carries `estimated_prefix_tokens` + `token_estimate_source` (`prompt_cache_observation_cache.rs`). We reuse that count directly to price a matched prefix and never re-tokenize the matched index. This is pure cross-request memoization of our own prior tiktoken estimate on the identical prefix bytes (deterministic, same basis) — it is **not** the rejected read-usage calibration, which would mix Anthropic's real tokens into a tiktoken-based comparison.
  - **Reuse is unconditional because incompatible provenance is unreachable by invariant.** We are the sole writer of `token_estimate_source` (always `local_tiktoken_v1`) and `hydrate_from_store` rejects any stored observation whose `hash_schema_version` differs from the current `HASH_SCHEMA_VERSION` (`prompt_cache_observation_cache.rs`). Therefore every in-memory warm entry carries a current-basis estimate, and the earlier "tokenize only indices with missing or incompatible provenance" branch is dead code — there is no reachable state in which a matched entry's estimate is stale or foreign-basis. Encoding a fallback (e.g. re-pricing against the owning breakpoint's deeper count) would over-price N-k reads for a case that cannot occur, so the fallback and its test are removed.
  - **When re-tokenization would matter (deferred).** The only future state that breaks the invariant is a **change of estimator** (`token_estimate_source` bump, e.g. swapping `local_tiktoken_v1` for a Claude-native tokenizer). At that migration, warm entries written under the old source coexist with the new estimator, and pricing a match against a foreign-basis estimate would mix token bases. Handling that requires re-tokenizing the matched index (or invalidating old-source entries) and is orthogonal to this ADR — it is tracked as separate work to be done **with** the estimator swap, not before it.
- **Honest complexity.** The bound is `O(total_block_bytes)` hashing + `O(Σ serialized-prefix-length(selected index))` tokenization. In the pathological case of `N` upstreams warmed at `N` distinct depths, every prefix is selected and tokenization is still quadratic in bytes; estimate-reuse (above) collapses this to the intended near-linear behavior once current-schema warm state exists. The eager, unconditional all-prefix tokenization in `prefix_token_counts` is what this ADR removes — not every theoretical `O(N²)`.
- Token counts are never needed to *select* a winner (that is structural), only to *price* an already-selected match and its downstream creation segments.
- Keep the existing tiktoken estimator (`local_tiktoken_v1`). A constant-factor error cancels in `cache_ratio = value / max_positive_value_in_tier`, so an approximate tokenizer is acceptable; a length/byte proxy is not, because the byte:token ratio varies by content (images, CJK, code, base64) and candidates are differentiated by exactly those differing content segments. The estimator choice is orthogonal to this ADR — the fix is to stop running it `O(N²)` times.

### Scoring by a structural breakpoint fold

Compute the mixed-TTL score by folding the resolved explicit or automatic breakpoints in **content-block-index order** (not by sorting on estimated token count, and not via fixed `A/B/C` positions):

- `A` = the matched prefix's content-block position (or start-of-prompt on a miss); `predicted_read = tokens(A)`.
- Because a prompt-cache write covers the cumulative prefix up to a breakpoint, per-TTL creation is defined by the **deepest breakpoint of that TTL that needs a write**, not by summing per-breakpoint segments. A breakpoint before `A` is covered; one after `A` needs a write; one at `A` needs a write only when the matched entry's TTL does not satisfy its requested TTL. Let `last_1h` / `last_5m` be the deepest write-needed breakpoint of each TTL. The 1h baseline is `tokens(A)` only when the matched entry itself is 1h, otherwise zero, so a same-index 5m→1h upgrade prices the full 1h prefix. Then `creation_1h = saturating(tokens(last_1h) - 1h_baseline)`; `boundary = tokens(last_1h)` (or `tokens(A)` when there is no 1h write); `creation_5m = saturating(tokens(last_5m) - boundary)`. Intermediate same-TTL breakpoints add no extra cost, because the prefix is cumulative.
- Subtracting region endpoints (rather than summing per-breakpoint segments) stays correct when estimates are non-monotonic. Worked examples: two 5m breakpoints estimating `100` then `90` → `creation_5m = tokens(last_5m) - 0 = 90` (a token-sort fold would wrongly give `100`); `1h(100)→5m(90)` → `creation_1h = 100`, `creation_5m = saturating(90 - 100) = 0`. It intentionally differs from the current `build_cache_score` (`lifecycle.rs:238-262`), which orders by token count (the token-max bug).
- **Missing-write determination is per `(breakpoint, requested TTL)`, not by position alone.** A breakpoint at index `i` needs a write whenever no live entry at `i` satisfies that breakpoint's TTL — including a *same-index TTL upgrade* (index `i` warm only as 5m, but a 1h breakpoint at `i` still needs a 1h write). The current `prefix_token_count > matched_prefix_tokens` filter (`lifecycle.rs:238`) misses this; the fold must test TTL compatibility at each breakpoint.
- **Reject provider-invalid TTL orderings before scoring.** Anthropic requires longer TTLs before shorter (1h… then 5m…). If a request violates that, mark cache simulation ineligible for it (forward as-is for the provider to reject) rather than manufacturing a routing advantage by reordering. Saturating arithmetic remains only as a guard against estimator non-monotonicity, emitting a drift signal — never silent reordering.

The monetary formula, `CACHE_LOG_BOOST`, cache-positive WRH keying, and quota-tier ordering from ADR 0007 are unchanged. This scoring preserves ADR 0007's **intended structural semantics**; it intentionally differs from the current `build_cache_score`, which selects/orders by token count (the token-max bug).

### Original 2026-07-10 hash cutover: SHA-256 → BLAKE3

Replace SHA-256 with BLAKE3 at all three key-derivation sites (`seed`, `from_block_digests`, `block_digest`). The chain structure, 32-byte output width, and `serde_json::to_vec` (sorted-key, deterministic) hash-input serialization are unchanged — only the compression function changes. Bump the domain-separation tags from `cc-lb-cache-v3:{seed,prefix,block}` to `cc-lb-cache-v4:*` so a schema-4 key can never be confused with a schema-3 one even by accident. BLAKE3 is already a workspace dependency (`Cargo.toml:48`).

- Bump `HASH_SCHEMA_VERSION` from `3` to `4`. Every prefix key changes, so v3 warm entries become inert; `hydrate_from_store` already skips mismatched `hash_schema_version` (`prompt_cache_observation_cache.rs:119`), so the deployment cold-starts for v4 keys with no data corruption. Because the release has not shipped, no backward compatibility is required: no dual-schema read path, no migration bridge — the version filter plus cold start is the whole story.
- Add golden tests covering seed derivation, per-block digest (with `cache_control` excluded), forward-chain extension, canonical-model seeding, and cross-process key stability. Update **all** hard-coded schema-3 fixtures and storage/hash tests (`tests/hash_golden.rs`) to schema-4 values — do not leave a stale v3 fixture asserting an old key. *(Superseded — see the schema-5 amendment below.)*
- Rationale for keeping a cryptographic (not rolling/reversible) hash: the key routes cache affinity, and a reversible/weak hash lets a client construct preimages to probe "is this prefix warm?" via the routing trace or to force affinity across tenants; a constant, seed-stable, collision/preimage-resistant hash is required for cross-process/replica stability (keys are rehydrated from storage on restart) and to prevent that probing. Collision resistance is not safety-critical here (a collision degrades routing quality and self-heals within TTL; it never corrupts a response or leaks cached content, because Anthropic re-keys on the real bytes), but BLAKE3 provides it for free, so there is no reason to trade it away.

### 2026-07-27 amendment — cache-semantics schema 5

The BLAKE3 decision above remains in force, but schema 4 no longer describes the complete provider prefix. Bump `HASH_SCHEMA_VERSION` from `4` to `5` and the domain-separation tags from `cc-lb-cache-v4:{seed,prefix,block}` to `cc-lb-cache-v5:*`. Schema 5 adds top-level automatic caching, the conditional invalidator salts below, and the previously omitted thinking, redacted_thinking, and tool_reference blocks to the prefix model.

Every prefix key changes because the seed, prefix, and block domain tags are renamed unconditionally. The conditional invalidator salts do not by themselves guarantee a key change: a request carrying none of those fields would otherwise hash identically. Requests containing thinking, redacted_thinking, or tool_reference blocks also change because those blocks now join the prefix chain. Existing schema-4 observations become inert because hydration already rejects rows whose `hash_schema_version` differs from the current version. The deployment therefore cold-starts the schema-4 warm state; no row rewrite, dual-read path, or data migration is required. Golden hash and storage fixtures move from schema 4 to schema 5 with the code.

Schema 5 also retires the legacy prefix hashes. `cache_prefix_hash`, `cache_prefix_hash_v2`, and `cache_prefix_hash_and_token_count_v2` had no production callers left — only tests — so they are deleted along with `tests/hash_golden.rs`, which existed solely to pin them. The v3 simulator is now the only prefix-hash path. The request fixtures that file used are retained at `tests/fixtures/hash_golden/` and are consumed by `tests/prompt_cache_byte_oracle/corpus.rs::hash_golden_cases`; the pinned schema-8 prefix keys, including the per-source salt-scope goldens, live in `tests/prompt_cache_structural_properties.rs`. Any reference to `tests/hash_golden.rs` or the deleted functions elsewhere in this ADR is historical.

### 2026-11-03 amendment — official billing-header identity exclusion (schema 6)

Schema 6 changes only effective prompt-cache identity for the official Anthropic API-key/OAuth route: when the effective authority is `https://api.anthropic.com` with the default port and no userinfo, the first `system[0]` object text block beginning exactly with `x-anthropic-billing-header:` is retained in raw request metadata but omitted from the effective chain, breakpoint eligibility, lookback, and observations. Anthropic upstreams using HTTP, non-default ports, userinfo, other hosts, or custom endpoints retain literal identity. Non-Anthropic requests remain neutral.

The route chooses an official or literal cache bundle per candidate. Warm lookup keys are the union of both bundles, but scoring, admission, failover, preview, cache-outcome metrics, observation, keep-alive, and final diagnostics use only the serving candidate's bundle. Older schema-5 observations are cold through the existing schema filter; no migration is required.

### 2026-12-08 amendment — string content shares singleton text-block identity (schema 7)

Anthropic renders a string `system` or string message `content` as one text block. A client can send the newest user turn as `[{"type":"text","text":"S","cache_control":...}]` and replay it as `"S"` once the breakpoint moves to a later turn. Schema 6 hashed the string form at path `system` or `messages[i].content` and the array form at `system[0]` or `messages[i].content[0]`, so the replayed turn produced a different block digest and every later prefix key diverged. The cache entry written by the earlier turn was unreachable by lookback, and routing lost affinity to the upstream that held it.

Schema 7 digests string `system` and string message `content` at the path of the equivalent singleton text block (`system[0]`, `messages[i].content[0]`). The block value already serialized identically (`{"text":"S","type":"text"}`) because `cache_control` is excluded from block digests. Only the digest path changes. The raw block path in analysis output is unchanged, so the official billing-header predicate still matches only an array `system[0]` text block; a string `system` beginning with `x-anthropic-billing-header:` keeps literal identity.

The seed, prefix, block, and salt domain tags move from `cc-lb-cache-v6:*` to `cc-lb-cache-v7:*`, so every prefix key changes. Schema-6 observations cold-start through the existing version filter; no migration, dual-read path, or plugin wire-version change is required.

### 2026-12-28 amendment — deferred tools join the prefix where they are referenced (schema 8)

Anthropic keeps a tool with `defer_loading: true` out of the initial prompt. [Tool use with prompt caching](https://platform.claude.com/docs/en/agents-and-tools/tool-use/tool-use-with-prompt-caching) states that deferred tools are not included in the system-prompt prefix and that a discovered definition is appended inline in the conversation. The [preserved-thinking guide](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/change-tools-or-instructions#deferred-tools) gives the same boundary for edits: adding, updating, or removing a deferred tool is not a change until a message or tool search result refers to it, and is a change afterward. Schema 7 hashed every `tools[]` object at its raw index, so any change to a deferred tool replaced every `system` and `messages` key and routing lost the upstream that held the cache.

Schema 8 follows that boundary:

- A deferred tool produces no `tools` block. The remaining tools are numbered densely, so deferred entries move no path, block index, or lookback window. A `cache_control` marker on a deferred tool is ignored; the API rejects that combination.
- The first message block that references a deferred tool includes the tool's current definition, both in its digest and in the serialized prefix size. The references are `tool_reference` entries in a `tool_result`, in `tool_search_tool_result.content.tool_references`, and in a `tool_addition` block. Keys are chained, so editing a referenced definition changes every key from the first reference onward and keeps the earlier ones. Later references add only their own block content, which keeps the added work within the size of the request body. Anthropic says it expands references throughout the history but does not say whether a repeated reference renders the definition again, so the size estimate counts each definition once and can be low if it does. A reference to a tool that is not deferred adds nothing, because that definition is already in the `tools` tier.
- A deferred definition that no reference could claim stays in the `tools` tier as sent. An edit to it then predicts a miss that can hit, which is safer than a predicted hit that misses. This covers three cases:
  - An `mcp_toolset` that [pins its tool list](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector#pin-mcp-tool-list), and `computer_toolset_*` and `browser_toolset_*` entries. Anthropic does not document which name a tool search result uses for their tools. `tool_addition` has its own `mcp_tool_reference` form, but that does not settle the search result.
  - A later tool that repeats the name of an earlier deferred tool.
  - A deferred tool without a name.
- An unpinned `mcp_toolset` leaves the `tools` tier when no tool can load up front after merging `configs` over `default_config` over the API defaults (`enabled: true`, `defer_loading: false`), as the [MCP connector](https://platform.claude.com/docs/en/agents-and-tools/mcp-connector#mcp-toolset-configuration) specifies. This includes an allowlist that disables tools by default and defers each enabled one. Its definitions are on the MCP server, not in the request, so a change to a referenced definition cannot be detected unless the conversation carries the server's `mcp_tool_listing` block, which is hashed like any other block.
- `defer_loading: false` on a tool counts as an omitted field in both the digest and the serialized prefix size. Anthropic does not state that the two forms share a cache entry; this is inferred from its documentation, which loads tools without the field up front and reports an all-deferred request as having no tool with `defer_loading=false`.

Both identity policies apply the rule. A compatible endpoint that ignores `defer_loading` renders every tool up front, so a changed deferred tool can produce a predicted hit that misses. That change invalidates the cache on every such upstream equally, so the prediction does not cause a worse routing choice. Hashing deferred tools for those endpoints would instead drop affinity on every gateway that does support tool search.

The seed, prefix, block, and salt domain tags move from `cc-lb-cache-v7:*` to `cc-lb-cache-v8:*`. Schema-7 observations cold-start through the existing version filter; no migration, dual-read path, or plugin wire-version change is required.

### 2026-07-27 amendment — invalidator salt scope

Provider invalidators follow the `tools → system → messages` prefix hierarchy: a change invalidates its own tier and every later tier. The simulator assigns each top-level invalidator through a named scope constant:

- `tool_choice`, the normalized thinking configuration, and resolved `output_config.effort` salt the chain at the first Message block.
- A transition between `speed: "fast"` and standard speed salts the chain at the first System block, falling through to the first Message block when the request has no System block.
- Tools-source block digests remain byte-stable across all of these changes.

Resolved effort normalizes an explicit model default to omission; for example, explicitly setting the default effort must not change the hash. Thinking and effort are kept at Messages scope even though the provider documents their tools/system effect as model-specific. A configuration change applies uniformly to every upstream: predicting an entry as still valid when it is not creates the same write cost wherever the request routes, while predicting a valid entry as invalid removes warm credit, fragments affinity, and can force an avoidable system-plus-tools creation on another upstream. `speed` stays at System scope because the provider states its system-and-messages invalidation unconditionally. Each assignment remains a named constant so evidence from the drift subscriber can switch one scope without restructuring the hash chain.

Thinking-block retention is also model-specific. Opus 4.5 and later and Sonnet 4.6 and later preserve prior thinking blocks, so later non-tool-result user content no longer invalidates those message prefixes. Earlier Opus and Sonnet models and every Haiku model still strip prior thinking blocks and invalidate the downstream message prefix. Fable 5, Mythos 5, and Mythos Preview follow the preserve behavior.

### Remove `warm_set_cap` from matching truth

Delete the read-time recency truncation from the matching path; matching must consider all live entries so the structurally longest match is never dropped. Do **not** relocate the cap to a write-time LRU: provider cache state can legitimately exceed 32 locally observed entries, and evicting by recency would manufacture semantic false misses.

Memory must be bounded without corrupting matching truth:

- **Actually delete expired entries.** `snapshot_for_upstream` currently *filters* expired entries but never removes them (`prompt_cache_observation_cache.rs:173-214`), so the in-memory map grows unbounded. Add real expiry eviction (opportunistic on access + a periodic sweep) so live cardinality is bounded by `unique-creation-rate × TTL`, not by lifetime.
- **Bounded overload mode.** If a `(upstream, model)` partition still exceeds a hard memory ceiling, do **not** keep an arbitrary recency subset (that can select a shorter false winner). Instead either spill exact entries to the already-indexed store for point lookup, or disable cache scoring for that partition entirely and fall back to cache-negative routing. Losing the optimization is acceptable; asserting a false longest match is not.
- Removing `warm_set_cap` also removes it from the config schema, its documentation, and the dynamic-view construction — not just the matching code.

### Response observation carries the selected match

Copy the **immutable routing-time match snapshot** consumed by response handling directly from the chosen candidate: matched prefix key, content-block index, actual stored TTL, estimated tokens, and token provenance. The qualifying membership is used during routing to populate the score/trace but does not need to be retained after the match content index and entry TTL are fixed; response write decisions use those two fields. Do **not** re-snapshot the warm map after routing — a concurrent upsert/expiry between routing and observation would attribute to a different entry than the one that drove the decision. Expiry for new writes and inferred hit refreshes is derived from upstream request dispatch time on both buffered and SSE paths, not copied from the old entry. `last_observed` remains the time the response usage was observed.

Response attribution is **inferential**, because Anthropic reports only aggregate `cache_read`/`cache_creation` usage and cannot say which local key hit:

- provider read `> 0` with a predicted match → refresh that predicted matched key as the **best guess** (this is the intended improvement over today, where a non-breakpoint `N-k` hit refreshes nothing). The observation path already extended inferred expiry on every verified hit by upserting the observation with a fresh expiry; this amendment changes which key is supplied for a non-breakpoint hit, not the pre-existing TTL-refresh behavior. Emit a confidence/agreement signal; make no correctness claim. A wrong guess self-heals within TTL. Do **not** refresh all candidates.
- provider read `> 0` with no predicted match → apply the no-match affirmative usage inference in the 2026-11-02 amendment. Infer one deepest eligible resolved explicit or automatic breakpoint only for affirmative numeric read-positive/create-zero evidence, with zero creation established by a flat total, complete nested counters, or a complete suffix pair; otherwise record an unknown/local-state-missing hit and do not fabricate a key.
- provider read `= 0` with a predicted match → do not refresh; record the prediction disagreement (feeds the drift metric).
- provider creation `> 0` → persist only the requested explicit or automatic breakpoints that the structural fold marked as needing a write (per `(breakpoint, TTL)`). Aggregate usage cannot prove per-breakpoint attribution (ADR 0007), and server-tool results may add their own 5-minute breakpoint, so this too stays explicitly inferential.

**Anchor expiry to upstream request dispatch on buffered and SSE paths.** [Anthropic's prompt-caching documentation](https://platform.claude.com/docs/en/build-with-claude/prompt-caching) measures the TTL from the start of the request that writes or reads the cache entry. Dispatch is a conservative lower bound for that provider request start. Derive expiry from dispatch plus the requested TTL with the configured grace margin subtracted; TTFB and generation time must not extend it. Receiving SSE `message_start` or completing a buffered response supplies observation evidence, not a later expiry anchor.

### ABI / schema / migration

The original pre-release lookback-DTO cutover removed fields outright instead of retaining compatibility shims or transitional `Option<u64>` fields. The schema-6, schema-7, and schema-8 identity updates keep the existing database schema and version filter; they add no dual-read path or plugin wire-version change.

- **Remove `prefix_token_count` from the lookback DTOs outright** (`cc_lb_plugin_api::types::CacheLookbackPrefix`, `cc_lb_contract::RequestCacheLookbackPrefix`); lookback carries key/index/distance/TTL-membership only. Retain `prefix_token_count` on requested breakpoints, on the matched score/trace, and on persisted observations (`estimated_prefix_tokens`).
- **No plugin wire change.** The filter wire struct `FilterRequest` (`crates/cc-lb-plugin-wire/src/v1/mod.rs:191-203`) carries only `cache_pricing` (`CachePricingSummary`) and `candidates` (`UpstreamCandidate`); it does **not** carry the lookback breakpoint DTOs, and neither `CachePricingSummary` nor `UpstreamCandidate` embeds `prefix_token_count`. The one in-tree router plugin (`plugins/router/cache-aware-wasmtime`) reads only `candidate.predicted_cache_read_tokens` (a `CacheScore` field we keep). Removing `prefix_token_count` from the lookback DTOs is therefore a pure in-process Rust type change: **no `WireVersion` bump, no rkyv/schema fingerprint regeneration, no plugin rebuild.** `WireVersion` exposes only `V1` (`crates/cc-lb-plugin-wire/src/schema.rs`) and stays `V1`.
- **No `request_events` migration is needed for this removal.** `request_events_v1` persists the *matched result* (`matched_v3_cache_key`, `matched_content_block_index`, `lookback_distance`, `predicted_cache_read_tokens`, `predicted_cache_creation_tokens_{5m,1h}`, `cache_value_micros`, …) in its payload JSON and `token_estimate_source` as a column, all of which we keep. The per-lookback token count is never stored as a column; if the breakpoint list is persisted as JSON anywhere, its serialized shape simply changes with the DTO (no schema migration). The `prompt_cache_observations` store schema is unaffected.
- Update DTO round-trip fixtures, request-event compatibility tests, and simulator conversions to the new shapes; **delete** (do not preserve) any test that only existed to tolerate the old lookback-token-count shape.
- The current `HASH_SCHEMA_VERSION 7→8` transition needs no data migration: the existing version filter cold-starts older observations. The historical `6→7`, `5→6`, and `4→5` transitions used the same filtering policy.

## Consequences

### Positive

- Setup CPU drops from unconditional `O(N²)` cumulative tokenization to `O(total_bytes)` hashing plus tokenization only of `requested breakpoints ∪ unique matched indices`; reusing persisted `estimated_prefix_tokens` for matched keys collapses the steady state to near-linear once schema-8 warm state exists.
- Matching becomes ordered `O(1)` point lookups with early stop instead of full per-upstream entry scans, sorts, and truncation.
- Match selection follows ADR 0007's structural rule (longest content-block prefix), removing the token-max discrepancy in the current `build_cache_score`.
- The selected match is carried immutably into observation, and a non-breakpoint `N-k` hit now refreshes a best-guess entry (inferential) instead of refreshing nothing — warm prefixes stop silently expiring under continuous reads.
- The 20-entry-plus cap regression (longest match truncated by recency) is eliminated, with real expiry eviction bounding memory.

### Negative

- Schema 8 cold-starts schema-7 and earlier warm observations on deploy; mismatched entries are ignored by the existing version filter. Provider caches are not cleared.
- The lookback DTO changes shape, but it does not cross the filter wire (`FilterRequest` carries only pricing + candidates), so there is no wire-version bump, no fingerprint regeneration, and no plugin rebuild.
- Removing the read-time cap makes the live matching set unbounded by count; memory now depends on real expiry eviction plus a bounded overload fallback, which must be verified under load.
- Response refresh remains inferential (aggregate provider usage cannot prove which local key hit); it is a best guess with drift telemetry, not a correctness guarantee.
- Worst-case tokenization (N upstreams at N distinct depths) is still superlinear before estimate-reuse warms; this is bounded by requested breakpoints + unique matched depths, not by total block count.

### Neutral

- Quota-tier ordering, the monetary formula, `CACHE_LOG_BOOST`, cache-positive WRH keying, and deterministic `serde_json` serialization for hash inputs (per ADR 0002/0007) are unchanged.
- The tiktoken estimator and `token_estimate_source = local_tiktoken_v1` are unchanged; any future estimator or usage calibration is a separate versioned change.

## Re-scan findings (setup path)

A final sweep of the `started → dispatch_started` window (`lifecycle.rs:1195-1688`) confirmed there is no second hidden hotspot:

- The request body is parsed once (`RequestBodyView::new`, sonic-rs, `lifecycle.rs:1198`) and reused via borrowed `&Value`; no re-parse.
- `analyze_v3_prompt_cache` runs exactly once per request in the hot path (at `lifecycle.rs:1237`), and unconditionally (not gated by the prompt-cache feature flag) because it feeds `ParseCompleted` telemetry. Making analysis structural-only removes the eager cost from this unconditional path too.
- The second tokenizer call site, `cache_prefix_hash_and_token_count_v2` (`lifecycle.rs:3628-3642`, `count_tokens` at `3638`), is legacy v2 and is referenced only from tests (`tests/hash_golden.rs` and the in-file `#[cfg(test)] mod tests`, `let legacy_v2`/`let legacy_v1` at `4772`/`4778`). It is not on the production hot path. *(Superseded — this call site was deleted in the schema-5 amendment.)*
- `build_cache_score` / `snapshot_for_upstream` run inside the routing timer (`route_ms ≈ 0` on the slow requests), so the per-upstream scan is a scaling/correctness concern addressed here, not the current 30s cause.

## Alternatives considered

- **Keep SHA-256.** Viable (hashing is not the bottleneck), but BLAKE3 is free, faster, already vendored, and lets us bump the schema once alongside the other cutover.
- **Reversible / rolling hash (Rabin-Karp, buzhash) for backward peeling.** Rejected: rolling hashes are reversible but not collision/preimage-resistant, and reversibility is unnecessary because the stored forward chain already gives `O(1)` backward indexing.
- **Collision-resistant incremental hashes (LtHash/MuHash/AdHash).** Rejected: they hash unordered sets, losing the prefix order/position semantics we require, and are heavier than BLAKE3 for no benefit.
- **Byte/char/block-count token proxy.** Rejected: the proxy:token ratio is content-dependent (images, CJK, code, base64), which distorts the read-vs-creation tradeoff and the `exp()` concentration exactly where candidates differ.
- **Provider-usage-only pricing.** Rejected for routing: usage arrives after the route decision and is aggregate-only for multi-breakpoint requests (ADR 0007). It remains the response-time calibration source.
- **Write-time LRU cap.** Rejected: bounds local knowledge by recency and manufactures false misses unrelated to provider cache state.
- **Per-block token summation or incremental tokenizer extension.** Rejected: BPE is non-additive at boundaries, so per-block sums and appended re-tokenization change the estimate.
- **Fast lookup but still tokenize every prefix.** Rejected: preserves the dominant quadratic setup cost.
- **Read-usage calibration for routing** (store Anthropic's actual `cache_read_input_tokens` per matched prefix key and reuse it as the routing estimate on later requests). Rejected. The routing comparison is relative and tier-normalized (`cache_ratio = value / max_positive_value_in_tier`), so a constant estimator factor cancels and the absolute token basis changes neither the ranking nor the cache-positive trigger. Worse, provider read tokens are only ever observed for the prefix that actually hit on the routed upstream — never for the counterfactual matched depths of the other candidates — so calibration would mix a real-token basis (observed prefixes) with a tiktoken basis (cold prefixes) inside the same comparison, breaking the constant-factor cancellation and giving cold candidates a spurious bias. The only absolute-token use is the observation-time cache-threshold filter (`cache_threshold_tokens`, e.g. 1024/4096), which bites only near the boundary for small prefixes (irrelevant to the large requests here) and can read provider usage directly at observation time without a stored calibration cache. Estimator-vs-provider drift is already monitored via the `cc_lb_cache_token_drift` metric. If estimator accuracy ever matters, improve the estimator consistently for all prefixes via a versioned `token_estimate_source`, not per-prefix partial calibration.

## Verification requirements

- **Differential oracle.** A deliberately slow reference that enumerates every breakpoint window, scans every entry, selects by highest structural index with full TTL membership, tokenizes all prefixes, and computes the structural breakpoint fold (index-ordered, per-`(breakpoint, TTL)`); property-based comparison of every optimized upstream match, score, trace, and observation action against it. Do not differential-test against current token-max behavior.
- **Structural properties.** Flatten order; deterministic chain extension; `cache_control` excluded from ordinary block digests; schema-8 automatic mode, official billing-header exclusion, string/singleton-array identity, and deferred-tool exclusion and expansion; tool-choice, thinking, effort, and speed salt scopes; thinking, redacted_thinking, and tool_reference inclusion; `N` and `N-19` hit, `N-20` miss; overlapping windows; duplicate-prefix memberships; at most four total breakpoints with automatic caching consuming one slot; valid and invalid mixed-TTL order; write persistence only at requested breakpoints.
- **Adversarial scoring.** Force token estimates that are equal or decrease with block position and prove the later structural hit still wins; verify the index-ordered per-`(breakpoint, TTL)` write-class fold for all-5m, all-1h, and 1h-then-5m requests (including decreasing-token and same-index-TTL-upgrade cases).
- **Cap regression.** More than 32 live matching entries with the structurally longest match outside the 32 most recent; prove it still wins and that `warm_set_cap` no longer changes routing.
- **Multi-upstream + observation.** Distinct matches per upstream; the selected match carried unchanged into response handling; a non-breakpoint `N-k` hit refreshed; non-selected upstreams untouched; provider read/prediction disagreement handled without fabricated state; buffered and SSE paths equivalent.
- **Performance gates.** Benchmark 1/20/128/~259 blocks at fixed and growing total size, and 1/32/256 upstreams; assert tokenizer-call count equals the number of unique selected indices and that no full entry scan/sort occurs; require approximately linear scaling with input size at fixed breakpoint/upstream counts and a p95 budget anchored to the ~181 ms single-prefix baseline. Prefer instrumentation counters over wall-clock assertions to avoid CI flake.
- **Proxy-path QA.** Through the running proxy (fake-anthropic upstream), deterministic write → lookback-hit including a non-breakpoint `N-k` hit, overlapping mixed-TTL windows, a cache miss/write, and multiple seeded upstream states; verify selected upstream, response status/body, routing trace, `request_events` A/B/C fields, persisted observation key, and refresh expiry. Optionally one minimal real-Anthropic aggregate-usage calibration if credentials permit, classified separately and with temporary credentials cleaned up.

## 2026-10-11 amendment — serialized prefix bytes and typed estimator provenance

The estimator this ADR calls `local_tiktoken_v1` has been replaced (since #767): the active `token_estimate_source` is `serialized_prefix_bytes_v1`, the UTF-8 byte length of the serialized JSON prefix. Prefix sizes are carried through the engine as `cc_lb_domain::PrefixBytes`, a `u64` byte count, not a raw token estimate.

Two consequences for the "reuse is unconditional" argument above:

- Provenance no longer rests on the sole-writer invariant alone. A persisted size can only be decoded through `PrefixBytes::from_persisted`, which returns `Some` only when the row's `token_estimate_source` equals `PrefixBytes::ESTIMATE_SOURCE`. Rows written by any other estimator — for example an older pod sharing the store during a rolling deploy — are dropped like hash-schema mismatches and treated as known-cold, never warm-matched on a foreign basis. (#766, #890)
- Token-denominated routing consumers (scoring and routing pricing), request events, and plugin wire v1 `predicted_cache_*_tokens` obtain the value only through `PrefixBytes::as_token_estimate()`, which returns the byte count unchanged as a token estimate. It bounds byte-level BPE tokenization of the serialized JSON from above but is not a bound on provider-billed tokens. Inline base64 payloads are embedded in the serialized prefix; URL and file-ID sources contribute their references. Neither serialized representation measures the provider's image or document tokens. This is the only conversion of `PrefixBytes` to a token estimate; the stored value is never presented as a provider-reported token count. The min-cacheable gate compares raw byte length against local o200k tokens of the serialized text, for which byte length is an upper bound.

Persisted column names, JSON keys, and plugin wire v1 field names are unchanged; the unit lives in `token_estimate_source`, not in the schema. Changing what producers measure requires changing `PrefixBytes::ESTIMATE_SOURCE`, at which point old-source rows become inert exactly as the deferred estimator-swap case above anticipated. (#766, #827, #890)

Limit admission uses a separate estimate: native Anthropic images receive a 4,784-token allowance, with one 4,000-token request floor. Local cache-prefix and uncached-tail regions are measured on that common basis and priced without overlap, including the applicable 1-hour write rate. The [runtime-management reference](../runtime-management.md#generation-usage-accounting) describes this admission policy and its limitations. It does not change serialized prefix bytes, hashes, routing scores, estimator provenance, or actual usage accounting.

## 2026-11-02 amendment — affirmative no-match attribution and keepalive observations

When structural matching predicts no cache match, attribution may infer one local breakpoint only from affirmative read-only usage evidence:

- `cache_read_input_tokens` is present, an unsigned integer, and greater than zero.
- Creation is explicitly numeric zero: flat `cache_creation_input_tokens: 0`, a complete `cache_creation` object with both `ephemeral_5m_input_tokens: 0` and `ephemeral_1h_input_tokens: 0`, or the complete suffix pair `cache_creation_input_tokens_5m: 0` and `cache_creation_input_tokens_1h: 0`.
- Every supplied creation representation must contain complete, valid unsigned counters, and all supplied totals must agree. Partial, null-containing, invalid, or contradictory representations make creation evidence unknown. Suffix fields are evidence-only; numeric accounting remains unchanged, and its defaults are not evidence.

Select exactly one deepest eligible resolved explicit or automatic breakpoint by content-block position. This inference applies only when no match was predicted. Missing or null counters cannot establish new evidence. For SSE, omitted or null fields preserve the corresponding prior evidence components; complete numeric flat, nested, or suffix snapshots replace the prior representation and may change evidence state. Partial, malformed, or contradictory snapshots invalidate evidence; partial nested or suffix SSE snapshots cannot be combined into zero evidence.

A zero read disables the new inferred-hit branch. Positive creation also disables only that branch: existing creation/write observations remain unchanged. Predicted-match attribution remains unchanged, including same-key TTL handling carried by the selected predicted entry. A predicted match is never replaced by a deeper inferred breakpoint. All such attribution remains inferential because aggregate provider usage does not identify the local prefix that hit.

An eligible successful read-only keepalive renewal attempts best-effort observation publication through the existing bounded, nonblocking sink. The shared decoder analyzes the exact transformed body dispatched to the provider, its canonical model, and its resolved explicit or automatic breakpoints with the actual eligibility set. The deepest breakpoint's identity and TTL come from that analysis, not the snapshot's scheduling TTL. Misses, errors, unsupported providers, and ambiguous usage produce no new keepalive observations.

The dispatcher captures an immutable absolute expiry anchor immediately before the actual signed HTTP dispatch. Publication uses that anchor, never finalizer time or a scheduler reconstruction of `now - cache_anchor_age`. It is attempted before finalization, rescheduling, or cap handling, so an otherwise eligible final successful renewal still attempts publication when a session cap prevents another renewal. Existing accounting, status, authorization, generation fencing, caps, scheduling, and failure behavior remain unchanged.

Publication and durable commit remain asynchronous and best effort; a full or closed sink or a storage failure must not turn a successful renewal into a failure. The existing observation store and shared-store decisions remain unchanged, with no storage-schema/API DTO migration, retry, outbox, or flush added. Publication does not establish synchronous commit or verify live provider cache state, provider acceptance, or a provider cache hit. Ordinary response observations retain their existing dispatch-based expiry anchor, and keepalive scheduling remains unchanged.
