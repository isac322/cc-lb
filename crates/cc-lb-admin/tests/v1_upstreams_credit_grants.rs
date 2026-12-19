use axum::http::StatusCode;
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyClass, ApiKeyUsagePollOutcome,
    OAuthTokensCreate, Provider, ProviderProjectSource, ProviderReportState, UpstreamApiKeyStore,
    UpstreamCreate, UpstreamKind, UpstreamStore,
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

    let list_org = harness
        .request("GET", "/admin/v1/openai/organization-credentials", None, None)
        .await;
    assert_eq!(list_org.status, StatusCode::OK, "{}", list_org.body);
    assert_eq!(list_org.body["credentials"].as_array().unwrap().len(), 1);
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
