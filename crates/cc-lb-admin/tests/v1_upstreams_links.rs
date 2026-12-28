use axum::http::StatusCode;
use cc_lb_storage_api::{
    OAuthTokensCreate, UpstreamCreate, UpstreamKind, UpstreamRecord, UpstreamStore,
    VertexApiVersion, VertexTarget, VertexUpstreamConfig,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api_key_support::{ApiKeyHarness, spawn_api_key_harness};

async fn create_oauth_upstream(
    harness: &ApiKeyHarness,
    name: &str,
    kind: UpstreamKind,
) -> UpstreamRecord {
    let id = Uuid::new_v4();
    let sealed = cc_lb_aead::EncryptedOAuthTokens::from_ciphertext(vec![1, 2, 3, 4]);
    UpstreamStore::create(
        harness.storage.as_ref(),
        UpstreamCreate {
            id,
            name: name.to_owned(),
            kind,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: sealed,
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
    .expect("create oauth upstream")
}

async fn create_api_upstream(
    harness: &ApiKeyHarness,
    name: &str,
    kind: UpstreamKind,
) -> UpstreamRecord {
    let id = Uuid::new_v4();
    let vertex = (kind == UpstreamKind::VertexCredential).then(|| VertexUpstreamConfig {
        target: VertexTarget::Regional {
            project_id: "proj-test-123".into(),
            location: "global".into(),
        },
        api_version: VertexApiVersion::V1Beta1,
        fallback_locations: Vec::new(),
    });
    let vertex_credential_type = (kind == UpstreamKind::VertexCredential)
        .then_some(cc_lb_storage_api::VertexCredentialType::ServiceAccount);
    UpstreamStore::create(
        harness.storage.as_ref(),
        UpstreamCreate {
            id,
            name: name.to_owned(),
            kind,
            base_url: None,
            api_key_ciphertext: Some(vec![1, 2, 3, 4]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex,
            vertex_credential_type,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("create api upstream")
}

#[tokio::test]
async fn upstream_links_crud_mn_family_validation_and_soft_delete() {
    let harness = spawn_api_key_harness().await;

    let anth_sub_1 =
        create_oauth_upstream(&harness, "Claude Sub 1", UpstreamKind::AnthropicOauth).await;
    let anth_sub_2 =
        create_oauth_upstream(&harness, "Claude Sub 2", UpstreamKind::AnthropicOauth).await;
    let anth_api_1 =
        create_api_upstream(&harness, "Claude Credits 1", UpstreamKind::AnthropicApiKey).await;
    let anth_api_2 =
        create_api_upstream(&harness, "Claude Credits 2", UpstreamKind::AnthropicApiKey).await;
    let openai_sub = create_oauth_upstream(&harness, "OpenAI Sub", UpstreamKind::OpenaiOauth).await;
    let gemini_sub = create_oauth_upstream(&harness, "Gemini Sub", UpstreamKind::GeminiOauth).await;
    let vertex_cred =
        create_api_upstream(&harness, "Vertex Credits", UpstreamKind::VertexCredential).await;

    // 1. M:N link creation: anth_sub_1 -> anth_api_1 & anth_api_2; anth_sub_2 -> anth_api_1
    let r1 = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_sub_1.id),
            Some(json!({
                "target_upstream_id": anth_api_1.id.to_string(),
                "note": "Monthly Max credit",
            })),
            None,
        )
        .await;
    assert_eq!(r1.status, StatusCode::CREATED, "{}", r1.body);
    assert_eq!(r1.body["direction"], "outgoing");
    assert_eq!(r1.body["relation"], "subscription_credits");
    assert_eq!(r1.body["peer_id"], anth_api_1.id.to_string());
    assert_eq!(r1.body["note"], "Monthly Max credit");

    let r2 = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_sub_1.id),
            Some(json!({ "target_upstream_id": anth_api_2.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(r2.status, StatusCode::CREATED, "{}", r2.body);

    let r3 = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_sub_2.id),
            Some(json!({ "target_upstream_id": anth_api_1.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(r3.status, StatusCode::CREATED, "{}", r3.body);

    // 2. Provider family match: Gemini OAuth -> Vertex credential is allowed.
    let rg = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", gemini_sub.id),
            Some(json!({ "target_upstream_id": vertex_cred.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(rg.status, StatusCode::CREATED, "{}", rg.body);

    // 3. Reject invalid links: cross-provider, self, oauth->oauth, api->api.
    let cross = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", openai_sub.id),
            Some(json!({ "target_upstream_id": anth_api_1.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(cross.status, StatusCode::BAD_REQUEST, "{}", cross.body);

    let self_link = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_sub_1.id),
            Some(json!({ "target_upstream_id": anth_sub_1.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(
        self_link.status,
        StatusCode::BAD_REQUEST,
        "{}",
        self_link.body
    );

    let oauth_to_oauth = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_sub_1.id),
            Some(json!({ "target_upstream_id": anth_sub_2.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(
        oauth_to_oauth.status,
        StatusCode::BAD_REQUEST,
        "{}",
        oauth_to_oauth.body
    );

    let api_to_api = harness
        .request(
            "POST",
            &format!("/admin/v1/upstreams/{}/links", anth_api_1.id),
            Some(json!({ "target_upstream_id": anth_api_2.id.to_string() })),
            None,
        )
        .await;
    assert_eq!(
        api_to_api.status,
        StatusCode::BAD_REQUEST,
        "{}",
        api_to_api.body
    );

    // 4. Both list and detail hydrate outgoing & incoming directions.
    let list_res = harness
        .request("GET", "/admin/v1/upstreams", None, None)
        .await;
    assert_eq!(list_res.status, StatusCode::OK, "{}", list_res.body);
    let list_arr = list_res.body["upstreams"]
        .as_array()
        .expect("upstreams array");
    let find_item = |id: Uuid| -> &Value {
        list_arr
            .iter()
            .find(|u| u["id"] == id.to_string())
            .expect("upstream present in list")
    };
    let sub1_links = find_item(anth_sub_1.id)["links"]
        .as_array()
        .expect("sub1 links");
    assert_eq!(sub1_links.len(), 2);
    assert!(sub1_links.iter().all(|l| l["direction"] == "outgoing"));

    let api1_links = find_item(anth_api_1.id)["links"]
        .as_array()
        .expect("api1 links");
    assert_eq!(api1_links.len(), 2);
    assert!(api1_links.iter().all(|l| l["direction"] == "incoming"));

    let detail_res = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{}", vertex_cred.id),
            None,
            None,
        )
        .await;
    assert_eq!(detail_res.status, StatusCode::OK, "{}", detail_res.body);
    let vertex_links = detail_res.body["links"].as_array().expect("vertex links");
    assert_eq!(vertex_links.len(), 1);
    assert_eq!(vertex_links[0]["direction"], "incoming");
    assert_eq!(vertex_links[0]["peer_id"], gemini_sub.id.to_string());

    // 5. Bidirectional DELETE works from either endpoint and returns 404 when absent.
    let del_reverse = harness
        .request(
            "DELETE",
            &format!(
                "/admin/v1/upstreams/{}/links/{}",
                anth_api_1.id, anth_sub_2.id
            ),
            None,
            None,
        )
        .await;
    assert_eq!(del_reverse.status, StatusCode::NO_CONTENT);

    let del_again = harness
        .request(
            "DELETE",
            &format!(
                "/admin/v1/upstreams/{}/links/{}",
                anth_sub_2.id, anth_api_1.id
            ),
            None,
            None,
        )
        .await;
    assert_eq!(del_again.status, StatusCode::NOT_FOUND);

    // 6. Soft-deleting anth_sub_1 removes its links from anth_api_1 and anth_api_2.
    let del_sub = harness
        .request(
            "DELETE",
            &format!("/admin/v1/upstreams/{}", anth_sub_1.id),
            None,
            Some("W/\"1\""),
        )
        .await;
    assert!(
        del_sub.status == StatusCode::NO_CONTENT || del_sub.status == StatusCode::OK,
        "unexpected delete status {}: {}",
        del_sub.status,
        del_sub.body
    );

    let api1_after = harness
        .request(
            "GET",
            &format!("/admin/v1/upstreams/{}/links", anth_api_1.id),
            None,
            None,
        )
        .await;
    assert_eq!(api1_after.status, StatusCode::OK);
    assert_eq!(api1_after.body["links"].as_array().unwrap().len(), 0);

    // 7. Audit rows emitted for link create/delete.
    let audits = harness.audit_rows().await;
    assert!(
        audits
            .iter()
            .any(|r| r.admin_action.as_deref() == Some("upstream_link_create"))
    );
    assert!(
        audits
            .iter()
            .any(|r| r.admin_action.as_deref() == Some("upstream_link_delete"))
    );
}
