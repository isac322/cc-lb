use std::future::ready;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use cc_lb_signers::{AnthropicKeySigner, ProviderKeyKind, ProviderKeySigner};
use cc_lb_upstream::{CoarseMintError, DynamicCredentialSource, MintedBearer};
use http_body_util::BodyExt as _;

use super::*;

fn bundle(profile: GeminiOAuthProfile) -> OAuthTokenBundle {
    OAuthTokenBundle {
        access_token: "fixture-bearer".to_owned(),
        refresh_token: String::new(),
        expires_at_unix_secs: 1000,
        issued_at_unix_secs: None,
        refresh_token_expires_at_unix_secs: None,
        account_id: None,
        project_id: Some("fixture-project".to_owned()),
        oauth_profile: profile,
        scopes: vec![],
        never_refresh: true,
        muse: None,
    }
}

#[test]
fn muse_catalog_uses_the_exchanged_key_without_client_identity() {
    let mut bundle = bundle(GeminiOAuthProfile::GeminiCli);
    let base = Url::parse("https://api.meta.ai/").unwrap();
    assert!(
        muse_oauth_catalog_request(&base, "/v1/models", &bundle).is_none(),
        "the OAuth token must not reach the inference host"
    );
    bundle.muse = Some(cc_lb_aead::MuseMintedKey {
        api_key: "LLM_1_test".to_owned(),
        minted_at_unix_secs: 1,
        api_origin: "https://api.meta.ai".to_owned(),
    });
    for path in MUSE_CATALOG_PATHS {
        let request = muse_oauth_catalog_request(&base, path, &bundle).unwrap();
        assert_eq!(request.method(), Method::GET);
        assert_eq!(request.uri(), format!("https://api.meta.ai{path}").as_str());
        assert_eq!(request.headers()[AUTHORIZATION], "Bearer LLM_1_test");
        assert!(request.headers()[AUTHORIZATION].is_sensitive());
        assert_eq!(request.headers().len(), 2);
    }
}

#[test]
fn muse_catalogs_merge_client_metadata_by_model_id() {
    let models = serde_json::json!({"object": "list", "data": [{"id": "a"}, {"id": "b"}]});
    let client = serde_json::json!({"object": "list", "data": [
        {"id": "b", "metadata": {"muse-code": {"modalities": {"input": ["text"]}}}},
        {"id": "client-only"},
    ]});
    let merged = merge_muse_catalogs(Some(models.clone()), Some(client.clone())).unwrap();
    assert_eq!(
        merged["data"],
        serde_json::json!([
            {"id": "a"},
            {"id": "b", "metadata": {"muse-code": {"modalities": {"input": ["text"]}}}},
            {"id": "client-only"},
        ])
    );
    assert_eq!(
        merge_muse_catalogs(Some(models.clone()), None),
        Some(models)
    );
    assert_eq!(
        merge_muse_catalogs(None, Some(client.clone())),
        Some(client)
    );
    assert_eq!(merge_muse_catalogs(None, None), None);
}

#[test]
fn oauth_catalog_preserves_native_auth_and_skips_codex() {
    let config = Config::default();
    let upstream = UpstreamRecord {
        kind: UpstreamKind::AnthropicOauth,
        ..UpstreamRecord::default()
    };
    let bundle = bundle(GeminiOAuthProfile::GeminiCli);
    let base = Url::parse("https://proxy.example/ignored?unused=1").unwrap();
    let request =
        oauth_catalog_request(&config, &upstream, Some(&base), &bundle, Some("limit=1000"))
            .unwrap();
    assert_eq!(request.method(), Method::GET);
    assert_eq!(request.uri(), "https://proxy.example/v1/models?limit=1000");
    assert_eq!(request.headers()["anthropic-beta"], "oauth-2025-04-20");
    assert_eq!(request.headers()["anthropic-version"], "2023-06-01");
    assert_eq!(request.headers()[AUTHORIZATION], "Bearer fixture-bearer");
    assert!(request.headers()[AUTHORIZATION].is_sensitive());
    assert!(!request.headers().contains_key("anthropic-workspace-id"));

    let upstream = UpstreamRecord {
        kind: UpstreamKind::XaiOauth,
        ..upstream
    };
    let request = oauth_catalog_request(&config, &upstream, Some(&base), &bundle, None).unwrap();
    assert_eq!(request.uri(), "https://proxy.example/v1/models");
    assert_eq!(request.headers()["x-xai-token-auth"], "xai-grok-cli");
    assert_eq!(
        request.headers()["x-grok-client-version"],
        cc_lb_oauth_protocol::XAI_GROK_CLIENT_VERSION
    );

    let upstream = UpstreamRecord {
        kind: UpstreamKind::OpenaiOauth,
        ..upstream
    };
    assert!(oauth_catalog_request(&config, &upstream, Some(&base), &bundle, None).is_none());
}

#[tokio::test]
async fn gemini_discovery_keeps_configured_code_assist_target_and_project() {
    let upstream = UpstreamRecord {
        kind: UpstreamKind::GeminiOauth,
        base_url: Some(
            Url::parse("https://gateway.example/custom/v1internal:generateContent?tenant=1")
                .unwrap(),
        ),
        ..UpstreamRecord::default()
    };
    let request = oauth_catalog_request(
        &Config::default(),
        &upstream,
        None,
        &bundle(GeminiOAuthProfile::Antigravity),
        None,
    )
    .unwrap();
    assert_eq!(request.method(), Method::POST);
    assert_eq!(
        request.uri(),
        "https://gateway.example/custom/v1internal:fetchAvailableModels?tenant=1"
    );
    assert_eq!(request.headers()[CONTENT_TYPE], "application/json");
    assert_eq!(request.headers()[AUTHORIZATION], "Bearer fixture-bearer");
    assert!(request.headers().contains_key(USER_AGENT));
    let bytes = request.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        serde_json::json!({"project": "fixture-project"})
    );
}

struct TestGoogleSource;

#[async_trait::async_trait]
impl DynamicCredentialSource for TestGoogleSource {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        MintedBearer::from_token(1, "fixture-wif-token", 1000)
    }

    fn invalidate_if_current(&self, _: u64) -> bool {
        panic!("a catalog probe must not invalidate a serving token");
    }

    fn quota_project(&self) -> Option<&str> {
        Some("fixture-quota-project")
    }
}

#[tokio::test]
async fn signed_catalog_uses_workspace_or_wif_quota_project_at_serving_host() {
    let base = Url::parse("https://gateway.example:8443/ignored?unused=1").unwrap();
    let record = UpstreamRecord {
        kind: UpstreamKind::AnthropicApiKey,
        ..UpstreamRecord::default()
    };
    let signer = AnthropicKeySigner::new("fixture-api-key", Some("wrkspc_fixture")).unwrap();
    let request = signed_catalog_get(
        &signer,
        &Upstream::AnthropicDirect {
            base_url: Some(base.clone()),
        },
        &record,
        &base,
        "/v1/models",
        Some("limit=1000&after_id=opaque%23id"),
        || true,
    )
    .await
    .unwrap();
    assert_eq!(request.method(), Method::GET);
    assert_eq!(
        request.uri(),
        "https://gateway.example:8443/v1/models?limit=1000&after_id=opaque%23id",
    );
    assert_eq!(request.headers()["x-api-key"], "fixture-api-key");
    assert_eq!(
        request.headers()["anthropic-workspace-id"],
        "wrkspc_fixture"
    );
    assert!(!request.headers().contains_key(AUTHORIZATION));

    let record = UpstreamRecord {
        kind: UpstreamKind::GeminiApiKey,
        credential_mode: CredentialMode::Wif,
        ..record
    };
    let signer =
        ProviderKeySigner::new_dynamic(ProviderKeyKind::Gemini, Arc::new(TestGoogleSource))
            .unwrap();
    let request = signed_catalog_get(
        &signer,
        &Upstream::GeminiDirect {
            base_url: Some(base.clone()),
        },
        &record,
        &base,
        "/v1beta/models",
        Some("pageSize=1000&pageToken=opaque%3Fcursor"),
        || true,
    )
    .await
    .unwrap();
    assert_eq!(
        request.uri(),
        "https://gateway.example:8443/v1beta/models?pageSize=1000&pageToken=opaque%3Fcursor",
    );
    assert_eq!(request.headers()[AUTHORIZATION], "Bearer fixture-wif-token");
    assert_eq!(
        request.headers()["x-goog-user-project"],
        "fixture-quota-project"
    );
    assert!(!request.headers().contains_key("x-goog-api-key"));
}

struct RequestOnlyWif {
    support: cc_lb_control::model_support::ModelSupport,
    upstream: UpstreamRecord,
    signings: AtomicUsize,
}

#[async_trait::async_trait]
impl DynamicCredentialSource for RequestOnlyWif {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        self.signings.fetch_add(1, Ordering::Relaxed);
        self.support
            .register_grant_source(&self.upstream)
            .observe(&["api.model.request".to_owned()], 1000);
        MintedBearer::from_token(1, "fixture-wif-token", 1000)
    }

    fn invalidate_if_current(&self, _: u64) -> bool {
        panic!("a catalog probe must not invalidate a serving token");
    }
}

#[tokio::test]
async fn wif_catalog_skips_signing_and_sending_with_explicit_list_denial() {
    let source = Arc::new(RequestOnlyWif {
        support: cc_lb_control::model_support::ModelSupport::default(),
        upstream: UpstreamRecord {
            id: Uuid::new_v4(),
            kind: UpstreamKind::OpenaiApiKey,
            credential_mode: CredentialMode::Wif,
            ..UpstreamRecord::default()
        },
        signings: AtomicUsize::new(0),
    });
    let base = Url::parse("https://api.openai.com/").unwrap();
    let signer = ProviderKeySigner::new_dynamic(ProviderKeyKind::Openai, source.clone()).unwrap();
    let direct = Upstream::OpenaiDirect { base_url: None };
    let path = "/v1/models";
    let allowed = || !source.support.scope_denies(&source.upstream, path, 100);
    assert!(allowed());

    // The first attempt sees the grant minted during signing and returns no request.
    assert!(
        signed_catalog_get(
            &signer,
            &direct,
            &source.upstream,
            &base,
            path,
            None,
            allowed
        )
        .await
        .is_none()
    );
    // The existing grant blocks the second attempt before signing.
    assert!(
        signed_catalog_get(
            &signer,
            &direct,
            &source.upstream,
            &base,
            path,
            None,
            allowed
        )
        .await
        .is_none()
    );
    assert_eq!(source.signings.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn catalog_http_does_not_follow_redirects_or_accept_oversized_responses() {
    use axum::Router;
    use axum::routing::get;
    use tokio_util::sync::CancellationToken;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let router = Router::new()
        .route(
            "/redirect",
            get(|| async { axum::response::Redirect::temporary("/catalog") }),
        )
        .route(
            "/catalog",
            get(|| async { r#"{"data":[{"id":"fixture-model"}]}"# }),
        )
        .route("/oversized", get(|| async { " ".repeat(2 << 20) }));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = super::super::http::json_http_client();
    let cancel = CancellationToken::new();
    let request = |path| {
        Request::get(format!("http://{address}{path}"))
            .body(Full::new(Bytes::new()))
            .unwrap()
    };
    let catalog = fetch_model_evidence(&client, request("/catalog"), &cancel)
        .await
        .unwrap();
    assert!(catalog.status.is_success());
    assert!(serde_json::from_slice::<Value>(&catalog.body).is_ok());
    let redirect = fetch_model_evidence(&client, request("/redirect"), &cancel)
        .await
        .unwrap();
    assert_eq!(redirect.status, StatusCode::TEMPORARY_REDIRECT);
    assert!(redirect.body.is_empty());
    assert!(
        fetch_model_evidence(&client, request("/oversized"), &cancel)
            .await
            .is_none()
    );
    cancel.cancel();
    assert!(
        fetch_model_evidence(&client, request("/catalog"), &cancel)
            .await
            .is_none()
    );
    server.abort();
}

#[test]
fn catalog_retry_is_bounded_without_delaying_rotated_credentials() {
    let mut upstream = UpstreamRecord {
        oauth_token_generation: 4,
        ..UpstreamRecord::default()
    };
    let attempt = Attempt::new(&upstream, 100);
    assert!(attempt.still_waiting(&upstream, 339));
    assert!(!attempt.still_waiting(&upstream, 340));
    assert!(!attempt.still_waiting(&upstream, 385)); // 300-second cadence minus 15 seconds of jitter
    upstream.owner_epoch += 1;
    assert!(!attempt.still_waiting(&upstream, 101));
    upstream.owner_epoch -= 1;
    upstream.oauth_token_generation += 1;
    assert!(!attempt.still_waiting(&upstream, 101));
}

fn page(body: Value) -> UsageFetchResponse {
    UsageFetchResponse {
        status: StatusCode::OK,
        body: Bytes::from(serde_json::to_vec(&body).unwrap()),
    }
}

#[tokio::test]
async fn paged_catalogs_merge_until_complete_and_encode_opaque_cursors() {
    for (kind, first, last, expected, field) in [
        (
            UpstreamKind::AnthropicApiKey,
            serde_json::json!({"data": [{"id":"early"}], "has_more":true, "last_id":"a&?#"}),
            serde_json::json!({"data": [{"id":"late"}], "has_more":false}),
            ["limit=1000", "limit=1000&after_id=a%26%3F%23"],
            "data",
        ),
        (
            UpstreamKind::GeminiApiKey,
            serde_json::json!({"models": [{"name":"models/early"}], "nextPageToken":"https://evil.test/?a=b"}),
            serde_json::json!({"models": [{"name":"models/late"}]}),
            [
                "pageSize=1000",
                "pageSize=1000&pageToken=https%3A%2F%2Fevil.test%2F%3Fa%3Db",
            ],
            "models",
        ),
    ] {
        let rows = vec![first[field][0].clone(), last[field][0].clone()];
        let mut pages = [page(first), page(last)].into_iter();
        let mut observed = Vec::new();
        let (_, result) = fetch_complete_catalog(kind, |query| {
            observed.push(query.unwrap());
            ready(pages.next())
        })
        .await
        .unwrap();
        assert_eq!(observed, expected.map(str::to_owned));
        let result = result.unwrap();
        assert_eq!(result[field], Value::Array(rows));
        assert!(result.get("has_more").is_none());
        assert!(result.get("nextPageToken").is_none());
    }
}

#[tokio::test]
async fn partial_catalog_is_discarded_after_bad_cursor_failure_or_page_cap() {
    let mut calls = 0;
    let result = fetch_complete_catalog(UpstreamKind::GeminiApiKey, |_| {
        calls += 1;
        ready(Some(page(
            serde_json::json!({"models": [], "nextPageToken": calls.to_string()}),
        )))
    })
    .await;
    assert!(result.is_none());
    assert_eq!(calls, MAX_CATALOG_PAGES);

    let mut calls = 0;
    let result = fetch_complete_catalog(UpstreamKind::AnthropicOauth, |_| {
        calls += 1;
        ready(Some(if calls == 1 {
            page(serde_json::json!({"data": [{"id":"first"}], "has_more":true, "last_id":"first"}))
        } else {
            UsageFetchResponse {
                status: StatusCode::FORBIDDEN,
                body: Bytes::new(),
            }
        }))
    })
    .await;
    assert!(result.is_none());
    assert_eq!(calls, 2);

    let mut calls = 0;
    let result = fetch_complete_catalog(UpstreamKind::GeminiApiKey, |_| {
        calls += 1;
        ready(Some(page(
            serde_json::json!({"models": [], "nextPageToken":"same"}),
        )))
    })
    .await;
    assert!(result.is_none());
    assert_eq!(calls, 2);

    let result = fetch_complete_catalog(UpstreamKind::XaiOauth, |_| {
        ready(Some(page(serde_json::json!({"data": [], "has_more":true}))))
    })
    .await;
    assert!(result.is_none());
}
