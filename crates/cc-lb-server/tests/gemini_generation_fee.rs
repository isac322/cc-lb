//! Models billed per request: real server, catalog loader, request log and durable limits.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::{MetaStore, PriceCatalogCache};
use serde_json::{Value, json};
use sqlx::{Row, SqlitePool, sqlite::SqlitePoolOptions};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::common;

const DEADLINE: Duration = Duration::from_secs(20);
const SONG: &str = "lyria-4";
const SPEECH: &str = "gemini-3.8-flash-tts";
const FEE: i64 = 100_000;

fn catalog() -> Value {
    json!({
        "gemini/lyria-4": {
            "litellm_provider": "gemini",
            "input_cost_per_token": 0.0,
            "output_cost_per_token": 0.0,
            "output_cost_per_image": 0.1,
            "supported_output_modalities": ["audio", "text"]
        },
        "gemini/gemini-3.8-flash-tts": {
            "litellm_provider": "gemini",
            "input_cost_per_token": 1e-6,
            "output_cost_per_token": 1e-5,
            "supported_output_modalities": ["audio"]
        }
    })
}

/// Answers with the case named by the request's prompt.
async fn provider(
    State((catalog, repriced)): State<(Value, Arc<Notify>)>,
    request: Request,
) -> Response {
    if request.uri().path() == "/catalog.json" {
        return Json(catalog).into_response();
    }
    let body = axum::body::to_bytes(request.into_body(), 1 << 20)
        .await
        .expect("request body");
    let request: Value = serde_json::from_slice(&body).expect("request JSON");
    let audio = json!({"candidates": [{
        "content": {"role": "model", "parts": [
            {"text": "[Verse]"},
            {"inlineData": {"mimeType": "audio/mpeg", "data": "SUQz"}}
        ]},
        "finishReason": "STOP"
    }]});
    let with_usage = |mut response: Value, output: u64| {
        response["usageMetadata"] = json!({
            "promptTokenCount": 5,
            "candidatesTokenCount": output,
            "totalTokenCount": 5 + output
        });
        response
    };
    match request["contents"][0]["parts"][0]["text"].as_str() {
        Some("song") => Json(with_usage(audio, 0)).into_response(),
        Some("unmeasured") => Json(audio).into_response(),
        Some("speech") => Json(with_usage(audio, 10)).into_response(),
        Some("blocked") => Json(with_usage(
            json!({"candidates": [{"finishReason": "PROHIBITED_CONTENT"}]}),
            0,
        ))
        .into_response(),
        Some("refused") => (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"code": 400, "message": "no", "status": "INVALID_ARGUMENT"}})),
        )
            .into_response(),
        Some("stream") => (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from(format!(
                "data: {audio}\n\ndata: {}\n\n",
                with_usage(audio.clone(), 0)
            )),
        )
            .into_response(),
        // The rest of the song waits until the test has changed the catalog.
        Some(case @ ("repriced" | "repriced unmeasured")) => {
            let last = if case == "repriced" {
                with_usage(audio, 10)
            } else {
                audio
            };
            let body = async_stream::stream! {
                let lyrics = json!({"candidates": [{"content": {"parts": [{"text": "[Verse]"}]}}]});
                yield Ok::<_, std::convert::Infallible>(format!("data: {lyrics}\n\n"));
                repriced.notified().await;
                yield Ok(format!("data: {last}\n\n"));
            };
            (
                [(header::CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(body),
            )
                .into_response()
        }
        other => panic!("unexpected case {other:?}"),
    }
}

async fn poll<T, F: Future<Output = Option<T>>>(what: &str, mut read: impl FnMut() -> F) -> T {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    loop {
        if let Some(value) = read().await {
            return value;
        }
        assert!(tokio::time::Instant::now() < deadline, "{what} timed out");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_request_that_returns_a_song_costs_its_flat_fee_once() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let guard = common::lock_custom_catalog().await;
    let repriced = Arc::new(Notify::new());
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base_url = format!("http://{}/", listener.local_addr().expect("address"));
    let router = Router::new()
        .fallback(provider)
        .with_state((catalog(), Arc::clone(&repriced)));
    let upstream = tokio::spawn(async move { axum::serve(listener, router).await });
    let directory = tempfile::tempdir().expect("catalog directory");
    let path = directory.path().join("catalog.json");
    let raw = catalog().to_string();
    std::fs::write(&path, &raw).expect("write catalog");
    let server = common::spawn_inprocess_server_with_custom_catalog(
        &format!(
            "[price_catalog]\nurl = \"{base_url}catalog.json\"\ncache_path = \"{}\"\n",
            path.display()
        ),
        vec![Limit {
            kind: LimitKind::CostUsd,
            window_secs: 3_600,
            cap_micros: 1_000_000_000,
        }],
        fake_anthropic::AppConfig::default(),
        1 << 20,
        &guard,
    )
    .await;
    poll("catalog installation", || async {
        (cc_lb_pricing::global_catalog().current().raw_json == raw.as_bytes()).then_some(())
    })
    .await;
    let client = reqwest::Client::new();
    common::create_upstream_with_credential(
        &client,
        server.admin_addr,
        server.admin_token,
        json!({"name": "songs", "kind": "gemini_api_key", "base_url": base_url}),
        common::FixtureCredential::ApiKey("loopback-song-key"),
    )
    .await;
    let pool: SqlitePool = SqlitePoolOptions::new()
        .connect(&format!("sqlite://{}", server.sqlite_path.display()))
        .await
        .expect("open request log");

    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(
            &format!(
                "sqlite://{}",
                directory.path().join("prices.sqlite").display()
            ),
            Arc::new(cc_lb_clock::SystemClock),
        )
        .await
        .expect("open price storage"),
    );
    storage.initialize().await.expect("create price storage");
    let loader = cc_lb_pricing::LiteLlmLoader::new(
        cc_lb_pricing::global_catalog().clone(),
        storage.clone(),
        base_url.clone(),
        path.clone(),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let flat = catalog();
    let mut by_token = catalog();
    for (field, price) in [
        ("input_cost_per_token", json!(1e-6)),
        ("output_cost_per_token", json!(1e-5)),
        ("output_cost_per_image", Value::Null),
    ] {
        by_token["gemini/lyria-4"][field] = price;
    }
    // Storage serves the catalog with the latest fetch time.
    let mut fetched_at_ms = 0;
    let mut install = async |prices: &Value| {
        fetched_at_ms += 1;
        let raw = prices.to_string();
        storage
            .put_price_snapshot(raw.as_bytes(), fetched_at_ms)
            .await
            .expect("store catalog");
        loader
            .install_latest_local()
            .await
            .expect("install catalog");
        let installed = cc_lb_pricing::global_catalog().current();
        assert_eq!(installed.raw_json, raw.as_bytes());
    };

    let mut spent = 0;
    // case, model, prices at the request and at the end of its response,
    // status, recorded cost, billed generations
    for (index, (case, model, before, after, status, cost, generations)) in [
        ("song", SONG, &flat, &flat, 200, Some(FEE), Some(1)),
        ("unmeasured", SONG, &flat, &flat, 200, Some(FEE), Some(1)),
        ("stream", SONG, &flat, &flat, 200, Some(FEE), Some(1)),
        ("blocked", SONG, &flat, &flat, 200, Some(0), None),
        ("refused", SONG, &flat, &flat, 400, None, None),
        // Audio billed by token keeps its token price and reports no unit.
        ("speech", SPEECH, &flat, &flat, 200, Some(5 + 100), None),
        ("unmeasured", SPEECH, &flat, &flat, 200, None, None),
        // The prices at the end of the response decide.
        ("repriced", SONG, &flat, &by_token, 200, Some(5 + 100), None),
        (
            "repriced unmeasured",
            SONG,
            &flat,
            &by_token,
            200,
            None,
            None,
        ),
        ("repriced", SONG, &by_token, &flat, 200, Some(FEE), Some(1)),
        (
            "repriced unmeasured",
            SONG,
            &by_token,
            &flat,
            200,
            Some(FEE),
            Some(1),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        install(before).await;
        let action = if case == "stream" || case.starts_with("repriced") {
            "streamGenerateContent?alt=sse"
        } else {
            "generateContent"
        };
        let mut response = client
            .post(format!(
                "http://{}/gemini/v1beta/models/{model}:{action}",
                server.proxy_addr
            ))
            .bearer_auth(&server.managed_key.plaintext)
            .json(&json!({"contents": [{"role": "user", "parts": [{"text": case}]}]}))
            .timeout(DEADLINE)
            .send()
            .await
            .expect("proxy response");
        assert_eq!(response.status().as_u16(), status, "{case}");
        if case.starts_with("repriced") {
            let first = response.chunk().await.expect("first chunk");
            assert!(first.is_some_and(|chunk| !chunk.is_empty()), "{case}");
            install(after).await;
            repriced.notify_one();
        }
        response.bytes().await.expect("complete body");

        let row = poll(case, || async {
            sqlx::query("SELECT * FROM request_events_v1 WHERE upstream_name = 'songs' ORDER BY id")
                .fetch_all(&pool)
                .await
                .expect("read request log")
                .into_iter()
                .nth(index)
        })
        .await;
        assert_eq!(
            row.get::<Option<i64>, _>("list_cost_usd_micros"),
            cost,
            "{index}: {case}"
        );
        let media = row
            .get::<Option<String>, _>("media_usage_json")
            .map(|media| serde_json::from_str::<Value>(&media).expect("media JSON"));
        assert_eq!(
            media.and_then(|media| media["audio_generations"].as_i64()),
            generations,
            "{index}: {case}"
        );
        spent += cost.unwrap_or_default();
    }
    // The limit is charged what the log records, and failures are refunded.
    poll("limit settlement", || async {
        let charged: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(cost_usd_micros), 0) FROM api_key_usage_buckets_v1 \
             WHERE key_id = ? AND bucket_width_secs = 60",
        )
        .bind(&server.managed_key.key_id)
        .fetch_one(&pool)
        .await
        .expect("read limit usage");
        assert!(charged <= spent, "charged {charged} of {spent}");
        (charged == spent).then_some(())
    })
    .await;
    upstream.abort();
}
