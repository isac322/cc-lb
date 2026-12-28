# Muse provider: sign-in, proxy, quota and cost

## Purpose

Prove that a Muse API key and a Muse Code subscription work from credential
setup to the client response, the event row, the cost and the admin UI. Cover
the transitions that change routing or display.

## §0 Environment

Follow §0.2 and §0.4 of [principal-api-key-issuance](principal-api-key-issuance.md)
for a disposable SQLite instance. Also set a writable price catalog, or token
costs stay empty:

```toml
[price_catalog]
cache_path = "<QA_ROOT>/litellm.json"
```

You need:

- two principals with one proxy key each (`alice`, `bob`)
- a Muse Code subscription account for `muse_oauth`
- a pay-as-you-go Meta Model API key for `muse_api_key`; without one, paste the
  subscription's exchanged key and expect the refusals below
- the official Muse Code client, run with its own `HOME` and `XDG_*` directories

Never send Muse Code headers from another client. Meta limits a subscription to
Muse Code, so test `muse_oauth` with the real client:

```bash
META_API_KEY="$ALICE_KEY" muse exec --json --base-url "$PROXY_URL/muse/v1" \
  --model muse-ember-1.1 "Read calc.py, fix the bug, then run it."
```

A subscription key pasted as an API key serves only some operations. On
2026-12-22 Meta refused these, both through cc-lb and directly:

| Operation | Meta's answer |
|---|---|
| Messages and Chat Completions generation | `403 client_attestation_denied` |
| Background Responses | `400`, not available for subscription accounts |
| Realtime voice | close `1011`, authentication temporarily unavailable |
| SAM segmentation | `429`, service temporarily unavailable |

Record such rows as BLOCKED, not PASS, and compare with a direct call to Meta.
Only fake-upstream tests cover them until a pay-as-you-go key is available.

Meta also answers `403` when a client other than Muse Code calls
`/muse-code/search`. Send `max_tokens` of at least 16 to Messages; Meta answers
a smaller value with `400` before it checks the client.

## §1 Point-in-time cases

| # | Given / when | Expected |
|---|---|---|
| P1 | No credential on `/muse/v1/status`, `/muse/v1/messages`, `/muse-code/models` | `401`; Anthropic envelope only on `/muse/v1/messages` |
| P2 | Valid, invalid key preflight | `ok`, then `rejected` with `key_invalid`; no inference request |
| P3 | Import Muse Code `auth.json` | Plan name and account shown, `muse_5h` and `muse_7d` fresh, no expiry |
| P4 | Responses: body, stream, `previous_response_id`, get, delete | Same shape as Meta; stream ends with `[DONE]` |
| P5 | `bob` uses `alice`'s response, file, container or video | `404` in the path, `409` in the body; nothing reaches Meta |
| P6 | `bob` lists files, containers and videos | Empty `data`, no foreign ID in the pagination fields |
| P7 | Image, then 4 seconds of transcription | Event costs of 10000 and 200 micro-USD |
| P8 | ASR socket: normal, binary first frame, second `authorization` | Close `1000`, `1008 invalid_handshake`, `1008 authorization_not_allowed` |
| P9 | Muse Code with the subscription and an API key both enabled: tool loop, web search, image, 3D download | Task completes; every event names the subscription upstream; later turns report cached tokens |
| P10 | Another client when only a subscription is enabled | `403 muse_subscription_requires_muse_code`, no upstream call |
| P11 | Device sign-in, then cancel a second sign-in | First creates the upstream; the cancelled one creates nothing |

## §2 State transitions

| # | When | Then |
|---|---|---|
| T1 | Poll a completed 4-second video three times | One event has the cost (320000 micro-USD), and `async_job_settlements_v1.settled_at` is set once |
| T2 | Meta answers `client_attestation_denied` to an API key | Access state becomes `subscription_only`; the key stays enabled |
| T3 | Muse Code streams a response | Quota moves without waiting for the scheduled poll |
| T4 | Disable the API-key upstream, then enable it | Other clients get `403`, then work again |
| T5 | Reconnect with a different Meta account | `account_mismatch`; the old credential still works |
| T6 | Reconnect with the same Meta account | Sign-in succeeds; Meta returns the same key |

## §3 Commands

```bash
sqlite3 -readonly "$DB" "SELECT list_status, model, upstream_name,
  list_cost_usd_micros, media_usage_json, ingress_provider, error_code
  FROM request_events_v1 ORDER BY id"
sqlite3 -readonly "$DB" "SELECT * FROM async_job_settlements_v1"
curl -fsS -H "Authorization: Bearer $ADMIN_TOKEN" \
  "$ADMIN_URL/admin/v1/subscription-quotas/latest"
```

## §4 Automated coverage

- `crates/cc-lb-engine/tests/muse_proxy.rs`: ownership, failover, attestation,
  settlement, background jobs, Messages containers
- `crates/cc-lb-server/src/app_realtime_websocket_tests.rs`: both sockets
- `crates/cc-lb-pricing/src/muse.rs`: unit prices and the 200K tier
- `crates/cc-lb-admin/src/v1/oauth/muse/tests.rs`,
  `crates/cc-lb-server/src/refresh/muse/tests.rs`: sign-in and key exchange
- `web/src/routes/-upstreams-loading.test.tsx`: connection and plan states

Manual only: real Meta answers, genuine Muse Code, and browser pixels at
1440 px and 390 px in both themes.

## §5 Verdict table

| Case | PASS / FAIL / BLOCKED | Evidence |
|---|---|---|
| P1–P11 | | |
| T1–T6 | | |
