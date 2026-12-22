//! A Muse subscription reports plan usage inside its own response stream. The
//! reading must reach storage and the client must still receive the event.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request as UpstreamRequest;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, MuseMintedKey, OAuthTokenBundle};
use cc_lb_config::Config;
use cc_lb_control::api_keys::key_store::{CreateParams, KeyStore};
use cc_lb_server::app::build_app_with_storage;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{
    MetaStore, OAuthTokensCreate, PrincipalCreate, PrincipalKind, PrincipalStore,
    SubscriptionQuotaWindow, UpstreamCreate, UpstreamStore, UpstreamSubscriptionQuotaStore,
};
use cc_lb_storage_sqlite::open_sqlite;
use http_body_util::BodyExt;
use tokio::net::TcpListener;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

const STREAM: &str = concat!(
    "event: response.created\n",
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"in_progress\",\"output\":[]}}\n\n",
    "event: response.subscription_usage\n",
    "data: {\"type\":\"response.subscription_usage\",\"subscription\":{\"window\":{\"used_percent\":12,\"window_duration_mins\":300},\"weekly\":{\"used_percent\":34}}}\n\n",
    "event: response.completed\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"object\":\"response\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":2,\"output_tokens\":2,\"total_tokens\":4}}}\n\n",
    "data: [DONE]\n\n",
);

async fn meta(request: UpstreamRequest) -> Response {
    if request.uri().path() != "/v1/responses" {
        return StatusCode::NOT_FOUND.into_response();
    }
    assert_eq!(request.headers()["authorization"], "Bearer LLM_1_test");
    ([("content-type", "text/event-stream")], STREAM).into_response()
}

#[tokio::test]
async fn muse_stream_usage_is_stored_as_subscription_quota()
-> Result<(), Box<dyn Error + Send + Sync>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = Url::parse(&format!("http://{}", listener.local_addr()?))?;
    let server =
        tokio::spawn(async move { axum::serve(listener, Router::new().fallback(meta)).await });

    let clock: cc_lb_clock::ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("storage.sqlite");
    let storage =
        Arc::new(open_sqlite(&format!("sqlite://{}", path.display()), clock.clone()).await?);
    storage.initialize().await?;
    let aead = Arc::new(AeadService::from_master_key([0; 32]));
    let id = Uuid::new_v4();
    let bundle = OAuthTokenBundle::for_muse(
        "muse-oauth-test".to_owned(),
        None,
        Some("alice@example.com".to_owned()),
        MuseMintedKey {
            api_key: "LLM_1_test".to_owned(),
            minted_at_unix_secs: 1,
            api_origin: "https://api.meta.ai/".to_owned(),
        },
    );
    UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            id,
            name: "muse-subscription".to_owned(),
            kind: UpstreamKind::MuseOauth,
            base_url: Some(base_url),
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens: EncryptedOAuthTokens::encrypt(&aead, &bundle, id.as_bytes())?,
                never_refresh: true,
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
    .await?;
    PrincipalStore::create(
        storage.as_ref(),
        PrincipalCreate {
            name: "client".to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        1,
    )
    .await?;
    let (_, secret) = KeyStore::new(storage.clone())
        .create(
            "client",
            CreateParams {
                label: "muse".to_owned(),
                description: None,
                expires_at_unix_secs: None,
                limit_overrides: Vec::new(),
            },
        )
        .await?;

    let mut config = Config {
        storage: cc_lb_config::StorageConfig::Sqlite { path },
        ..Default::default()
    };
    config.runtime.data_dir = Some(dir.path().to_path_buf());
    config.aead.key_env = "__CC_LB_TEST_KEY__".to_owned();
    // The usage poll would record its own reading from Meta's real endpoint.
    for job in config.scheduler.recurring_jobs.values_mut() {
        job.enabled = false;
    }
    let app =
        build_app_with_storage(config, None, storage.clone(), storage.clone(), aead, clock).await?;

    let response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/muse/v1/responses")
                .header("authorization", format!("Bearer {}", secret.expose()))
                .header("content-type", "application/json")
                .header("x-client-id", "tbh:tui")
                .header("user-agent", "muse-build/1.5.1")
                .body(Body::from(
                    r#"{"model":"muse-spark-1.3","input":"hi","stream":true}"#,
                ))?,
        )
        .await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    let body = String::from_utf8_lossy(&body);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("response.subscription_usage"), "{body}");

    // The quota writer stores the reading after the response.
    let deadline = Instant::now() + Duration::from_secs(5);
    let samples = loop {
        let samples = storage
            .list_latest_subscription_quota_for_upstreams(&[id])
            .await?;
        if samples.len() >= 2 || Instant::now() >= deadline {
            break samples;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let utilization = |window| {
        samples
            .iter()
            .find(|sample| sample.window == window)
            .and_then(|sample| sample.utilization)
    };
    assert_eq!(
        utilization(SubscriptionQuotaWindow::MuseFiveHour),
        Some(0.12)
    );
    assert_eq!(utilization(SubscriptionQuotaWindow::MuseWeekly), Some(0.34));
    server.abort();
    Ok(())
}
