use axum::http::StatusCode;
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyClass, ApiKeyUsagePollOutcome, OAuthTokensCreate,
    Provider, ProviderProjectSource, ProviderReportState, UpstreamApiKeyStore, UpstreamCreate,
    UpstreamCreditGrantWrite, UpstreamKind, UpstreamStore,
};
use serde_json::json;
use uuid::Uuid;

use crate::api_key_support::{HARNESS_NOW_UNIX_SECS, spawn_api_key_harness};

#[tokio::test]
async fn credit_grant_crud_usage_math_billing_stop_and_reported_repoll_regression() {
    let harness = spawn_api_key_harness().await;
    let now = HARNESS_NOW_UNIX_SECS;

    // 1. Seed OpenAI API key upstream in 'reported' state due for re-poll.
    let openai_id = Uuid::new_v4();
    let openai = UpstreamStore::create(
        harness.storage.as_ref(),
        UpstreamCreate {
            id: openai_id,
            name: "OpenAI Credits".to_owned(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3, 4]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: Some(ApiKeyAccessWrite {
                verified: true,
                key_class: ApiKeyClass::OrgScoped,
                key_hint: "sk-...test".to_owned(),
                api_key_id: Some("key_1".to_owned()),
                needs_workspace: false,
                capabilities: ApiKeyCapabilities::not_checked(),
                remediation: Vec::new(),
                usage_report_state: None,
                provider: Some(Provider::Openai),
                project_id: Some("proj_1234".to_owned()),
                project_source: Some(ProviderProjectSource::Configured),
                provider_report_state: Some(ProviderReportState::Reported),
                provider_report_status_metadata: None,
                wif_principal: None,
                last_error: None,
                checked_at_unix_secs: Some(now - 600),
                last_attempt_at_unix_secs: now - 600,
            }),
        },
    )
    .await
    .expect("create openai upstream");

    // Seed usage poll outcome with provider_report_state='reported' and due next_poll_after.
    UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        openai_id,
        openai.revision,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now - 600,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::Reported),
            provider_report_status_metadata: None,
            wif_principal: None,
            access_revision_seen: 1,
            consecutive_failures: 0,
            next_poll_after_unix_secs: Some(now - 10),
            last_success_at_unix_secs: Some(now - 600),
            legacy_key_hint: None,
            claim_token: None,
            buckets: Vec::new(),
        },
    )
    .await
    .expect("write reported outcome");

    // REGRESSION CHECK: 'reported' OpenAI upstream MUST be returned and claimable for re-poll.
    let candidates = UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
        harness.storage.as_ref(),
        now,
        Some(openai_id),
        10,
    )
    .await
    .expect("list candidates");
    assert_eq!(candidates.len(), 1, "reported OpenAI upstream must re-poll");
    let claimed = UpstreamApiKeyStore::claim_api_key_usage_poll(
        harness.storage.as_ref(),
        openai_id,
        openai.revision,
        Uuid::new_v4(),
        now + 60,
        "sk-...test",
        now,
    )
    .await
    .expect("claim reported candidate");
    assert!(claimed, "reported OpenAI upstream must be claimable");

    // 2. Credit grant rejected on OAuth subscription upstreams.
    let oauth_id = Uuid::new_v4();
    UpstreamStore::create(
        harness.storage.as_ref(),
        UpstreamCreate {
            id: oauth_id,
            name: "Claude Sub".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: cc_lb_aead::EncryptedOAuthTokens::from_ciphertext(vec![1, 2, 3]),
                never_refresh: false,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create oauth");
    let oauth_reject = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{oauth_id}/credit-grant"),
            Some(json!({ "total_amount_usd_micros": 200_000_000 })),
            None,
        )
        .await;
    assert_eq!(oauth_reject.status, StatusCode::BAD_REQUEST);

    // 3. PUT credit grant -> GET /usage includes credit_grant -> DELETE removes it.
    let put_grant = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{openai_id}/credit-grant"),
            Some(json!({
                "total_amount_usd_micros": 200_000_000,
                "baseline_spent_usd_micros": 50_000_000,
                "tracking_start_unix_secs": now - 86_400,
                "expires_at_unix_secs": now + 86_400 * 30,
                "label": "Pro 200 monthly credit",
            })),
            None,
        )
        .await;
    assert_eq!(put_grant.status, StatusCode::OK, "{}", put_grant.body);

    let usage_res = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{openai_id}/usage?range=24h"),
            None,
            None,
        )
        .await;
    assert_eq!(usage_res.status, StatusCode::OK, "{}", usage_res.body);
    let cg = &usage_res.body["credit_grant"];
    assert_eq!(cg["total_amount_usd_micros"], 200_000_000);
    assert_eq!(cg["baseline_spent_usd_micros"], 50_000_000);
    assert_eq!(cg["estimated_remaining_usd_micros"], 150_000_000);
    assert_eq!(cg["superseded_by_billing_stop"], false);
    assert_eq!(cg["label"], "Pro 200 monthly credit");

    let del_grant = harness
        .request(
            "DELETE",
            &format!("/admin/v1/upstreams/{openai_id}/credit-grant"),
            None,
            None,
        )
        .await;
    assert_eq!(del_grant.status, StatusCode::NO_CONTENT);

    // 4. Multi-org OpenAI reporting credentials CRUD & redaction.
    let bad_org = harness
        .request(
            "PUT",
            "/admin/v1/openai/organization-credentials/bad-id",
            Some(json!({ "administrator_key": "sk-admin-secret-1234" })),
            None,
        )
        .await;
    assert_eq!(bad_org.status, StatusCode::BAD_REQUEST);

    let put_org = harness
        .request(
            "PUT",
            "/admin/v1/openai/organization-credentials/org-testOrg1234",
            Some(json!({
                "administrator_key": "sk-admin-secret-value-9999",
                "label": "Personal Org",
            })),
            None,
        )
        .await;
    assert_eq!(put_org.status, StatusCode::OK, "{}", put_org.body);
    assert!(!put_org.body.to_string().contains("sk-admin-secret-value"));
    assert_eq!(put_org.body["organization_id"], "org-testOrg1234");
    assert_eq!(put_org.body["label"], "Personal Org");

    // A dropped `lable` would clear the stored label.
    for uri in [
        "/admin/v1/openai/organization-credentials/org-testOrg1234",
        "/admin/v1/openai/organization-credential",
    ] {
        let misspelled = harness
            .request(
                "PUT",
                uri,
                Some(json!({
                    "administrator_key": "sk-admin-secret-value-0000",
                    "lable": "x",
                })),
                None,
            )
            .await;
        assert_eq!(
            misspelled.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{uri}: {}",
            misspelled.body
        );
        assert_eq!(misspelled.body["error"], "validation_failed", "{uri}");
        assert_eq!(misspelled.body["field"], "lable", "{uri}");
        assert!(
            !misspelled
                .body
                .to_string()
                .contains("sk-admin-secret-value")
        );
    }
    let single = harness
        .request(
            "GET",
            "/admin/v1/openai/organization-credential",
            None,
            None,
        )
        .await;
    assert_eq!(single.body["status"], "not_configured", "{}", single.body);

    let list_org = harness
        .request(
            "GET",
            "/admin/v1/openai/organization-credentials",
            None,
            None,
        )
        .await;
    assert_eq!(list_org.status, StatusCode::OK, "{}", list_org.body);
    assert_eq!(list_org.body["credentials"], json!([put_org.body]));
    assert!(!list_org.body.to_string().contains("sk-admin-secret-value"));

    let del_org = harness
        .request(
            "DELETE",
            "/admin/v1/openai/organization-credentials/org-testOrg1234",
            None,
            None,
        )
        .await;
    assert_eq!(del_org.status, StatusCode::NO_CONTENT);
    let del_org_again = harness
        .request(
            "DELETE",
            "/admin/v1/openai/organization-credentials/org-testOrg1234",
            None,
            None,
        )
        .await;
    assert_eq!(del_org_again.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn credit_grant_refuses_overspent_and_already_expired_values() {
    let harness = spawn_api_key_harness().await;
    let storage = harness.storage.as_ref();
    let now = HARNESS_NOW_UNIX_SECS;
    let id = Uuid::new_v4();
    UpstreamStore::create(
        storage,
        UpstreamCreate {
            id,
            name: "Credit rules".to_owned(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3, 4]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create upstream");
    let path = format!("/admin/v1/upstreams/{id}/credit-grant");
    let overspent = "credit_spent_above_total";
    let expired = "credit_expiry_not_after_start";

    // Nothing is stored yet, so an omitted start means now.
    for (body, code) in [
        (
            json!({"total_amount_usd_micros": 100, "baseline_spent_usd_micros": 101}),
            overspent,
        ),
        (
            json!({
                "total_amount_usd_micros": 100,
                "tracking_start_unix_secs": now,
                "expires_at_unix_secs": now - 1,
            }),
            expired,
        ),
        (
            json!({
                "total_amount_usd_micros": 100,
                "tracking_start_unix_secs": now,
                "expires_at_unix_secs": now,
            }),
            expired,
        ),
        (
            json!({"total_amount_usd_micros": 100, "expires_at_unix_secs": now}),
            expired,
        ),
    ] {
        let refused = harness.request("PUT", &path, Some(body), None).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
        assert_eq!(refused.body["error"], code);
        assert!(
            storage
                .get_upstream_credit_grant(id)
                .await
                .unwrap()
                .is_none()
        );
    }

    // All spent and a one-second life are the last accepted values.
    let edge = harness
        .request(
            "PUT",
            &path,
            Some(json!({
                "total_amount_usd_micros": 100,
                "baseline_spent_usd_micros": 100,
                "tracking_start_unix_secs": now,
                "expires_at_unix_secs": now + 1,
            })),
            None,
        )
        .await;
    assert_eq!(edge.status, StatusCode::OK, "{}", edge.body);
    let stored = storage.get_upstream_credit_grant(id).await.unwrap();

    // Each date is checked against the stored other one.
    for body in [
        json!({"total_amount_usd_micros": 200, "tracking_start_unix_secs": now + 1}),
        json!({"total_amount_usd_micros": 200, "expires_at_unix_secs": now}),
    ] {
        let refused = harness.request("PUT", &path, Some(body), None).await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
        assert_eq!(refused.body["error"], expired);
        assert_eq!(storage.get_upstream_credit_grant(id).await.unwrap(), stored);
    }

    // Values from before these rules stay readable, correctable and removable.
    let legacy = UpstreamCreditGrantWrite {
        upstream_id: id,
        total_amount_usd_micros: 100,
        baseline_spent_usd_micros: 300,
        tracking_start_unix_secs: now,
        expires_at_unix_secs: Some(now - 10),
        label: None,
        updated_at_unix_secs: now,
    };
    storage.upsert_upstream_credit_grant(&legacy).await.unwrap();
    let usage = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{id}/usage?range=24h"),
            None,
            None,
        )
        .await;
    assert_eq!(usage.status, StatusCode::OK, "{}", usage.body);
    let grant = &usage.body["credit_grant"];
    assert_eq!(grant["baseline_spent_usd_micros"], 300);
    assert_eq!(grant["estimated_remaining_usd_micros"], 0);
    let corrected = harness
        .request(
            "PUT",
            &path,
            Some(json!({
                "total_amount_usd_micros": 300,
                "baseline_spent_usd_micros": 300,
                "expires_at_unix_secs": null,
            })),
            None,
        )
        .await;
    assert_eq!(corrected.status, StatusCode::OK, "{}", corrected.body);
    storage.upsert_upstream_credit_grant(&legacy).await.unwrap();
    let removed = harness.request("DELETE", &path, None, None).await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn credit_grant_edit_preserves_tracking_start_and_expiry_and_includes_partial_start_bucket() {
    let harness = spawn_api_key_harness().await;
    let now = HARNESS_NOW_UNIX_SECS;

    let openai_id = Uuid::new_v4();
    let openai = UpstreamStore::create(
        harness.storage.as_ref(),
        UpstreamCreate {
            id: openai_id,
            name: "OpenAI Partial Bucket".to_owned(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3, 4]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: Some(ApiKeyAccessWrite {
                verified: true,
                key_class: ApiKeyClass::OrgScoped,
                key_hint: "sk-...part".to_owned(),
                api_key_id: None,
                needs_workspace: false,
                capabilities: ApiKeyCapabilities::not_checked(),
                remediation: Vec::new(),
                usage_report_state: None,
                provider: Some(Provider::Openai),
                project_id: Some("proj_part".to_owned()),
                project_source: Some(ProviderProjectSource::Configured),
                provider_report_state: Some(ProviderReportState::Reported),
                provider_report_status_metadata: None,
                wif_principal: None,
                last_error: None,
                checked_at_unix_secs: Some(now - 600),
                last_attempt_at_unix_secs: now - 600,
            }),
        },
    )
    .await
    .expect("create openai upstream");

    let day_start = now / 86_400 * 86_400;
    let mid_day_start = day_start + 3_600 * 6 + 123;
    let expiry = now + 86_400 * 30;

    UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        openai_id,
        openai.revision,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now - 60,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::Reported),
            provider_report_status_metadata: None,
            wif_principal: None,
            access_revision_seen: 1,
            consecutive_failures: 0,
            next_poll_after_unix_secs: Some(now + 600),
            last_success_at_unix_secs: Some(now - 60),
            legacy_key_hint: None,
            claim_token: None,
            buckets: vec![cc_lb_storage_api::UpstreamApiUsageBucketWrite {
                attribution: cc_lb_storage_api::ApiUsageAttribution::Workspace,
                subject_id: "proj_part".to_owned(),
                bucket_width_secs: 86_400,
                bucket_start_unix_secs: day_start,
                model: "gpt-5".to_owned(),
                uncached_input_tokens: 1_000,
                cache_creation_5m_input_tokens: 0,
                cache_creation_1h_input_tokens: 0,
                cache_read_input_tokens: 0,
                output_tokens: 500,
                list_cost_micros: 12_000_000,
            }],
        },
    )
    .await
    .expect("seed day bucket");

    // Create grant with mid-day tracking start and explicit expiry.
    let created = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{openai_id}/credit-grant"),
            Some(json!({
                "total_amount_usd_micros": 100_000_000,
                "baseline_spent_usd_micros": 10_000_000,
                "tracking_start_unix_secs": mid_day_start,
                "expires_at_unix_secs": expiry,
                "label": "Initial",
            })),
            None,
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{}", created.body);

    // Label-only edit omits tracking_start_unix_secs and expires_at_unix_secs -> both preserved.
    let edited = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{openai_id}/credit-grant"),
            Some(json!({
                "total_amount_usd_micros": 100_000_000,
                "baseline_spent_usd_micros": 10_000_000,
                "label": "Renamed",
            })),
            None,
        )
        .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(edited.body["tracking_start_unix_secs"], mid_day_start);
    assert_eq!(edited.body["expires_at_unix_secs"], expiry);
    assert_eq!(edited.body["label"], "Renamed");

    // Partial starting day bucket MUST be included in observed_spend_usd_micros.
    let usage = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{openai_id}/usage?range=24h"),
            None,
            None,
        )
        .await;
    assert_eq!(usage.status, StatusCode::OK, "{}", usage.body);
    assert_eq!(
        usage.body["credit_grant"]["observed_spend_usd_micros"],
        12_000_000
    );
    assert_eq!(
        usage.body["credit_grant"]["estimated_remaining_usd_micros"],
        78_000_000
    );

    // Explicit null clears expires_at_unix_secs while still preserving tracking_start_unix_secs.
    let cleared = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{openai_id}/credit-grant"),
            Some(json!({
                "total_amount_usd_micros": 100_000_000,
                "baseline_spent_usd_micros": 10_000_000,
                "expires_at_unix_secs": null,
                "label": "No expiry",
            })),
            None,
        )
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert_eq!(cleared.body["tracking_start_unix_secs"], mid_day_start);
    assert!(cleared.body["expires_at_unix_secs"].is_null());
}

#[tokio::test]
async fn openai_org_id_persists_validates_exposes_and_gates_wif_polling() {
    let harness = spawn_api_key_harness().await;
    let now = HARNESS_NOW_UNIX_SECS;

    let wif_with_org_id = Uuid::new_v4();
    let wif_with_org = UpstreamStore::create_wif(
        harness.storage.as_ref(),
        cc_lb_storage_api::UpstreamWifCreate {
            id: wif_with_org_id,
            name: "OpenAI WIF Org".to_owned(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: cc_lb_domain::WifConfig::for_identity(
                "gke-prod",
                cc_lb_domain::WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id: "idp_test01".to_owned(),
                    service_account_id: "user-test01".to_owned(),
                    subject_token_type: cc_lb_domain::OpenaiSubjectTokenType::Jwt,
                    expected_audience: "https://api.openai.com/v1".to_owned(),
                },
            ),
        },
    )
    .await
    .expect("create wif with org");

    let wif_without_org_id = Uuid::new_v4();
    UpstreamStore::create_wif(
        harness.storage.as_ref(),
        cc_lb_storage_api::UpstreamWifCreate {
            id: wif_without_org_id,
            name: "OpenAI WIF NoOrg".to_owned(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: cc_lb_domain::WifConfig::for_identity(
                "gke-prod",
                cc_lb_domain::WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id: "idp_test02".to_owned(),
                    service_account_id: "user-test02".to_owned(),
                    subject_token_type: cc_lb_domain::OpenaiSubjectTokenType::Jwt,
                    expected_audience: "https://api.openai.com/v1".to_owned(),
                },
            ),
        },
    )
    .await
    .expect("create wif without org");

    let rev_str = format!("W/\"{}\"", wif_with_org.revision);
    // Invalid org id rejected on PATCH.
    let bad_patch = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({ "openai_org_id": "invalid" })),
            Some(rev_str.as_str()),
        )
        .await;
    assert_eq!(bad_patch.status, StatusCode::BAD_REQUEST);

    // Valid org id + project_id persisted, advances spec_revision, and exposes top-level openai_org_id.
    let ok_patch = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({
                "openai_org_id": "org-personal1234",
                "project_id": "proj_wiforg",
            })),
            Some(rev_str.as_str()),
        )
        .await;
    assert_eq!(ok_patch.status, StatusCode::OK, "{}", ok_patch.body);
    assert_eq!(ok_patch.body["openai_org_id"], "org-personal1234");
    assert!(ok_patch.body["api_key_access"].is_null());
    let rev_num_after_set = ok_patch.body["spec_revision"].as_u64().unwrap();
    assert!(
        rev_num_after_set > wif_with_org.revision,
        "scope-only PATCH must advance spec_revision"
    );
    let rev_after_set = format!("W/\"{rev_num_after_set}\"");

    // Concurrent scope PATCH using the old If-Match revision must conflict.
    let concurrent_patch = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({ "openai_org_id": "org-concurrent12" })),
            Some(rev_str.as_str()),
        )
        .await;
    assert_eq!(concurrent_patch.status, StatusCode::CONFLICT);
    // Candidate read at the old revision cannot claim after the scope PATCH.
    let stale_claim = UpstreamApiKeyStore::claim_api_key_usage_poll(
        harness.storage.as_ref(),
        wif_with_org_id,
        wif_with_org.revision,
        Uuid::new_v4(),
        now + 60,
        "",
        now,
    )
    .await;
    assert!(
        matches!(
            stale_claim,
            Err(cc_lb_storage_api::StorageError::Conflict { .. })
        ),
        "expected Conflict for stale claim, got {stale_claim:?}"
    );

    // Only the OpenAI WIF upstream WITH openai_org_id is eligible to poll.
    let cands_with = UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
        harness.storage.as_ref(),
        now,
        Some(wif_with_org_id),
        10,
    )
    .await
    .expect("list candidates with org");
    assert_eq!(cands_with.len(), 1);

    // Seed a Reported daily bucket + credit grant and verify GET /usage returns real provenance.
    let day_start = now / 86_400 * 86_400;
    let rev_num = ok_patch.body["spec_revision"].as_u64().unwrap();
    UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        wif_with_org_id,
        rev_num,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now - 30,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::Reported),
            provider_report_status_metadata: None,
            wif_principal: None,
            access_revision_seen: 0,
            consecutive_failures: 0,
            next_poll_after_unix_secs: Some(now + 600),
            last_success_at_unix_secs: Some(now - 30),
            legacy_key_hint: None,
            claim_token: None,
            buckets: vec![cc_lb_storage_api::UpstreamApiUsageBucketWrite {
                attribution: cc_lb_storage_api::ApiUsageAttribution::Workspace,
                subject_id: "proj_wiforg".to_owned(),
                bucket_width_secs: 86_400,
                bucket_start_unix_secs: day_start,
                model: "gpt-5".to_owned(),
                uncached_input_tokens: 1_000,
                cache_creation_5m_input_tokens: 0,
                cache_creation_1h_input_tokens: 0,
                cache_read_input_tokens: 0,
                output_tokens: 500,
                list_cost_micros: 7_000_000,
            }],
        },
    )
    .await
    .expect("seed OpenAI WIF reported bucket");
    let put_wif_grant = harness
        .request(
            "PUT",
            &format!("/admin/v1/upstreams/{wif_with_org_id}/credit-grant"),
            Some(json!({
                "total_amount_usd_micros": 50_000_000,
                "baseline_spent_usd_micros": 0,
                "tracking_start_unix_secs": day_start + 3_600,
            })),
            None,
        )
        .await;
    assert_eq!(
        put_wif_grant.status,
        StatusCode::OK,
        "{}",
        put_wif_grant.body
    );
    let wif_usage = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{wif_with_org_id}/usage?range=24h"),
            None,
            None,
        )
        .await;
    assert_eq!(wif_usage.status, StatusCode::OK, "{}", wif_usage.body);
    assert_eq!(wif_usage.body["source"], "real");
    assert_eq!(wif_usage.body["provider_report_state"], "reported");
    assert_eq!(wif_usage.body["project_id"], "proj_wiforg");
    assert_eq!(
        wif_usage.body["credit_grant"]["observed_spend_usd_micros"],
        7_000_000
    );
    assert_eq!(
        wif_usage.body["credit_grant"]["estimated_remaining_usd_micros"],
        43_000_000
    );

    // Atomic rollback: stale If-Match and name conflict must leave openai_org_id unchanged.
    let stale_patch = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({ "openai_org_id": "org-shouldNotSave1" })),
            Some("W/\"999\""),
        )
        .await;
    assert_eq!(stale_patch.status, StatusCode::CONFLICT);
    let conflict_patch = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({
                "name": "OpenAI WIF NoOrg",
                "openai_org_id": "org-shouldNotSave2",
            })),
            Some(rev_after_set.as_str()),
        )
        .await;
    assert_eq!(conflict_patch.status, StatusCode::CONFLICT);
    let still_original = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            None,
            None,
        )
        .await;
    assert_eq!(still_original.body["openai_org_id"], "org-personal1234");

    // not_configured -> reset on per-org credential upsert -> re-enters poll candidates.
    UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        wif_with_org_id,
        rev_num,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now - 10,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::NotConfigured),
            provider_report_status_metadata: Some(
                "provider=openai;credential=not_configured".to_owned(),
            ),
            wif_principal: None,
            access_revision_seen: 0,
            consecutive_failures: 1,
            next_poll_after_unix_secs: None,
            last_success_at_unix_secs: None,
            legacy_key_hint: None,
            claim_token: None,
            buckets: Vec::new(),
        },
    )
    .await
    .expect("mark not_configured");
    assert!(
        UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
            harness.storage.as_ref(),
            now,
            Some(wif_with_org_id),
            10,
        )
        .await
        .expect("list after not_configured")
        .is_empty()
    );
    let put_per_org = harness
        .request(
            "PUT",
            "/admin/v1/openai/organization-credentials/org-personal1234",
            Some(json!({ "administrator_key": "sk-admin-reset-test-1234" })),
            None,
        )
        .await;
    assert_eq!(put_per_org.status, StatusCode::OK, "{}", put_per_org.body);
    assert_eq!(
        UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
            harness.storage.as_ref(),
            now,
            Some(wif_with_org_id),
            10,
        )
        .await
        .expect("list after per-org credential upsert")
        .len(),
        1
    );

    // In-flight claim on an eligible row is invalidated when per-org credential rotates.
    let inflight_token = Uuid::new_v4();
    let claimed = UpstreamApiKeyStore::claim_api_key_usage_poll(
        harness.storage.as_ref(),
        wif_with_org_id,
        rev_num,
        inflight_token,
        now + 120,
        "",
        now,
    )
    .await
    .expect("claim eligible row");
    assert!(claimed);
    let rotate_per_org = harness
        .request(
            "PUT",
            "/admin/v1/openai/organization-credentials/org-personal1234",
            Some(json!({ "administrator_key": "sk-admin-rotated-test-5678" })),
            None,
        )
        .await;
    assert_eq!(
        rotate_per_org.status,
        StatusCode::OK,
        "{}",
        rotate_per_org.body
    );
    let stale_outcome = UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        wif_with_org_id,
        rev_num,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::Denied),
            provider_report_status_metadata: Some("provider=openai;credential=denied".to_owned()),
            wif_principal: None,
            access_revision_seen: 0,
            consecutive_failures: 1,
            next_poll_after_unix_secs: None,
            last_success_at_unix_secs: None,
            legacy_key_hint: None,
            claim_token: Some(inflight_token),
            buckets: Vec::new(),
        },
    )
    .await;
    assert!(
        matches!(
            stale_outcome,
            Err(cc_lb_storage_api::StorageError::Conflict { .. })
        ),
        "expected Conflict for stale in-flight poll after credential upsert, got {stale_outcome:?}"
    );
    assert_eq!(
        UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
            harness.storage.as_ref(),
            now,
            Some(wif_with_org_id),
            10,
        )
        .await
        .expect("list after invalidated in-flight claim")
        .len(),
        1
    );

    // not_configured -> reset on scope PATCH -> re-enters poll candidates.
    UpstreamApiKeyStore::write_api_key_usage_poll_outcome(
        harness.storage.as_ref(),
        wif_with_org_id,
        rev_num,
        &ApiKeyUsagePollOutcome {
            attempted_at_unix_secs: now - 5,
            usage_report_state: None,
            provider: Some(Provider::Openai),
            provider_report_state: Some(ProviderReportState::NotConfigured),
            provider_report_status_metadata: None,
            wif_principal: None,
            access_revision_seen: 0,
            consecutive_failures: 1,
            next_poll_after_unix_secs: None,
            last_success_at_unix_secs: None,
            legacy_key_hint: None,
            claim_token: None,
            buckets: Vec::new(),
        },
    )
    .await
    .expect("mark not_configured again");
    let rescoped = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({ "project_id": "proj_wiforg2" })),
            Some(rev_after_set.as_str()),
        )
        .await;
    assert_eq!(rescoped.status, StatusCode::OK, "{}", rescoped.body);
    let rev_after_rescope = format!("W/\"{}\"", rescoped.body["spec_revision"].as_u64().unwrap());
    assert_eq!(
        UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
            harness.storage.as_ref(),
            now,
            Some(wif_with_org_id),
            10,
        )
        .await
        .expect("list after scope patch")
        .len(),
        1
    );

    let cands_without = UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
        harness.storage.as_ref(),
        now,
        Some(wif_without_org_id),
        10,
    )
    .await
    .expect("list candidates without org");
    assert!(cands_without.is_empty());

    // Clearing org id removes eligibility again.
    let cleared = harness
        .request(
            "PATCH",
            &format!("/admin/v1/upstreams/{wif_with_org_id}"),
            Some(json!({ "clear_openai_org_id": true })),
            Some(rev_after_rescope.as_str()),
        )
        .await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["openai_org_id"].is_null());

    let cands_cleared = UpstreamApiKeyStore::list_api_key_usage_poll_candidates(
        harness.storage.as_ref(),
        now,
        Some(wif_with_org_id),
        10,
    )
    .await
    .expect("list candidates after clear");
    assert!(cands_cleared.is_empty());
}
