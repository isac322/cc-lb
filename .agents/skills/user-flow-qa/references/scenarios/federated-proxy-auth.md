# Federated proxy authentication (WIF / OIDC) user-flow QA

## Purpose

Verify the end-to-end user flow for RFC 7523 federated proxy authentication across storage, the admin API, the proxy data plane, and the real admin-web UI:

- **Point in time:** Newly created OIDC issuers and claim-mapping rules match incoming assertions, JIT-provision a `human` principal + `principal_external_identities` row, mint short-lived Ed25519 `at+jwt` tokens, and keep `request_events_v1.key_id IS NULL`.
- **State transition:** Admin mutations (disabling the JIT principal, narrowing `allowed_models`, rotating/retiring signing keys, and `409` stale-revision conflicts) immediately propagate across proxy auth enforcement and Admin Web UI views without leaving raw assertions or tokens in logs or storage.

## 0. Isolated environment

Start an isolated `cc-lb` server (disposable SQLite DB + ports, or PostgreSQL when testing multi-replica convergence) with the built `web/dist` embedded (or dev proxy in front of the Admin API), plus a local mock OIDC IdP / inline JWKS signer and mock upstream.

## 1. Admin Web UI: create issuer & JIT mapping rule

1. Navigate to `/federation` in the real browser (`1440×900` desktop and `390×844` mobile viewports).
2. Assert initial empty state renders cleanly without horizontal overflow.
3. Click **Add issuer**, fill **Display name**, **Issuer URL**, **Accepted audiences**, and (in air-gapped QA) expand **Advanced: Inline JWKS** and paste the mock IdP public JWKS. Submit **Create issuer**.
4. Assert `POST /admin/v1/federation/issuers` returns `201` with an `ETag`, and the issuer row appears with `Enabled` status.
5. Click **Add rule**, choose the created issuer, select `jit_human`, set `email_domain`, `token_ttl_secs = 900`, and **Create rule**. Assert `201` and rule row appears.

## 2. Token exchange & proxy traffic

1. Execute `POST /v1/oauth/token` (and `/anthropic/v1/oauth/token`) with `grant_type=urn:ietf:params:oauth:grant-type:jwt-bearer` and a verified OIDC assertion (`email_verified = true`).
2. Assert `200 OK`, `Cache-Control: no-store`, `Pragma: no-cache`, and an Ed25519 `at+jwt` (`typ = "at+jwt"`).
3. Send `POST /v1/messages` authenticated via `Authorization: Bearer <at+jwt>` (and `GET /api/oauth/usage`, allowed for `human` principals). Assert `200 OK` and confirm upstream never received the bearer token or ingress headers.
4. Refresh `/federation` and navigate via the External Identities link to `/principals?selectedId=<principal_id>`.
5. Assert the **Federation** card displays the linked external `(authority, subject)` identity and the Logs page shows `key_id = —` (`NULL`) attributed to the JIT principal.

## 3. Revision conflict (`409`), principal disable & signing key lifecycle

1. Mutate the issuer via `PATCH /admin/v1/federation/issuers/{id}` behind the scenes to bump `revision`.
2. Edit and submit the stale issuer form in the UI modal; assert the `409 Conflict` banner (`Revision conflict`) renders cleanly and **Refresh data** clears it after reloading.
3. Disable the JIT principal via the accessible confirmation dialog on `/principals`; assert the same unexpired `at+jwt` immediately returns `403` on `/v1/messages`.
4. Return to `/federation`, click **Rotate signing key** → confirm; assert a new `active` KID appears while the prior KID becomes `verify_only`. Click **Retire** on the `verify_only` KID → confirm; assert old tokens signed by that KID immediately return `401`.

## 4. Automatic selection: narrower match wins, ambiguity denies

1. In an isolated issuer with an inline JWKS and accepted audience `qa`, create two enabled `explicit_principal` rules for different active principals: `a-fallback` with `{}` and `z-specific` with `{"sub_exact":"qa-agent","audiences_any":["qa"]}`. Read back the rules via the admin API and check the Federation table shows the audience on `z-specific`. For SQLite, verify both persisted rule matchers through a read-only query.

   ```sql
   SELECT name, match_claims_json, revision
   FROM federation_rules_v1
   WHERE issuer_id = '<fixture issuer ID>'
   ORDER BY name;
   ```

2. Exchange a verified fixture assertion with `sub: "qa-agent"` and `aud: ["qa"]`, without `federation_rule_id`. Expect `200` and confirm a proxy request using the returned credential is attributed to the specific principal in Logs. The earlier-sorting fallback must not win.
3. PATCH `a-fallback` with its current `If-Match` revision so its matcher is identical to `z-specific`. Verify the new matcher and revision in storage and the admin API, then refresh the UI and verify both rows show the same filters.
4. Repeat the same exchange without a hint. Expect `access_denied`, no downstream token, and an exchange audit entry identifying both candidate rule IDs. Repeat with the `z-specific` rule ID as the hint and confirm it succeeds.
5. If the test issuer also configures `proxy_header`, repeat the same before/after sequence through the trusted local edge with the mock assertion header: expect the specific principal before the PATCH and denial after it. Direct proxy authentication has no rule hint. Run each before/after request against the replica serving the admin write, where federation view updates are synchronous.

## 5. `explicit_principal` visibility and bidirectional navigation (`/federation` ↔ `/principals`)

1. From `/federation`, verify the `→ <principal>` target link on an `explicit_principal` mapping rule navigates to `/principals?selectedId=<principal_id>`.
2. On `/principals?selectedId=<principal_id>`, verify the **Federation** section lists only `explicit_principal` rules targeting that principal (rule name, ID, issuer name/URL, claim summary, TTL, and `Manage in Federation` link) without rendering `Unlink` buttons on rule rows or a redundant `Enabled` badge on active rules/issuers.
3. Disable the targeting rule (or parent issuer) via Admin API (`PATCH` with `If-Match`) and refresh `/principals`; verify the `Disabled` (or `Issuer disabled`) exception badge appears immediately. Delete the rule and verify the section transitions to `"No federation rules or linked external identities."` (unless `jit_human` external identities remain linked).
