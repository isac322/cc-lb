# WIF billing and credential recovery

## Environment

Use a disposable local SQLite deployment and a loopback-only upstream. Follow the listener and static-admin setup in `principal-api-key-issuance.md`. Use a synthetic subject file under a local allowed root. Never put a production credential in this fixture. For the split check, run `cc-lb-admin` with the same store as a credential worker. Use the test exchange transport in `api_key_recovery::wif_recheck::tests` for success and provider rejection. Do not send a real provider request.

## Upgrade and UI checks

1. On a build before the billing-history migration, create two Anthropic WIF upstreams with different names and `skip_preflight` enabled. Record their IDs and revisions from `GET /admin/v1/upstreams`. For each, insert a local `request_events_v1` row with a unique `event_id`, `request_id` and `list_event_key`, its `upstream_id`, current `ts` and `list_ts_ms`, model, `list_status = 400`, `upstream_error_type = 'invalid_request_error'` and the synthetic message `Your credit balance is too low to access the Anthropic API.` Disable the second upstream through the admin API, advancing its revision.
2. Start the new build against a SQLite backup of that store. Before serving traffic it should restore one row in `upstream_api_key_stop_v1`. Compare `GET /admin/v1/upstreams/{id}/usage?range=7d` with `/upstreams?selectedId={id}&range=7d` in a browser at 1440px and 390px. The first upstream shows exhausted credits and a scheduled check. The edited one shows only a historical rejection.
3. Rename the first upstream, then disable it. The stop survives both edits. Refresh the detail page after each write. A disabled upstream has no next check. Re-enable it and verify the schedule returns. Change only a Vertex location through each edit path in `wif_vertex_target_parity`. A project replacement must discard evidence for the previous project.
4. For split deployments submit **Re-check** on the saved WIF upstream. Expect HTTP 202. Compare the returned ID with `GET /admin/v1/upstreams/{id}?recheck_id={recheck_id}`. Wait for the worker to settle the receipt. A failed check must leave the billing stop intact. Repeat with a verified exchange in the worker fixture. A successful exchange makes the billing probe due. Only a metered success clears the stop. Reload and restart to check that the old request does not recreate it.

## Verdict

| Flow | Automated proof | Additional observation | Result |
|---|---|---|---|
| Upgrade and restart | `wif_billing_upgrade`, `wif_backfill_is_one_shot` | Compare seeded DB, usage API and browser | Record pass or failure |
| Routing and identity | `wif_provider_billing_stops`, `wif_billing_identity_fence`, `wif_vertex_target_parity` | Count upstream attempts and token exchanges | Record pass or failure |
| Recovery | `wif_verified_recovery`, `wif_delegated_exchange`, `wif_recheck::tests` | Verify receipt ID and suspension text after refresh | Record pass or failure |
| Responsive view | `CreditStrip`, `WifDetailSection`, `UsageReportLink` | Inspect clipping, focus, labels and stale times on both widths | Record pass or failure |
