use crate::config_admin_common;

use std::sync::Arc;

use axum::http::{StatusCode, header};
use cc_lb_clock::{ClockHandle, TestClock};
use cc_lb_config::Config;
use cc_lb_storage_api::{
    PricingCompleteness, PricingCompletenessInput, RequestEvent, RequestEventStore, Storage,
    UpstreamCreate, UpstreamKind, UpstreamStore, UsageRollupResolution, UsageRollupStore,
    derive_pricing_completeness, normalize_usage_rollup_dimension,
};

use config_admin_common::{
    app, authed_bytes, authed_bytes_with_headers, authed_json, temp_storage,
    temp_storage_with_clock, test_state, test_state_with_clock,
};
use serde_json::Value;
use uuid::Uuid;

const TEST_NOW_UNIX_SECS: u64 = 1_700_000_000;

async fn usage_returns_200_grouped_by_model() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));

    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=model",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["range"], "1h");
    assert_eq!(body["group_by"], "model");
}

async fn usage_principal_filter_precedes_every_grouping_and_intersects_provider_scope() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let now = current_unix_secs(clock.as_ref());
    let principal_a = Uuid::from_u128(0xA1).to_string();
    let principal_b = Uuid::from_u128(0xB1).to_string();
    let anthropic_id = Uuid::from_u128(0xF1);
    let openai_id = Uuid::from_u128(0xF2);
    for (id, name, kind) in [
        (anthropic_id, "anthropic", UpstreamKind::AnthropicOauth),
        (openai_id, "openai", UpstreamKind::OpenaiOauth),
    ] {
        UpstreamStore::create(
            storage.as_ref(),
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: name.to_owned(),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
    }
    for (request_id, principal, upstream_id, tokens) in [
        ("a-anthropic", &principal_a, anthropic_id, 3),
        ("b-anthropic", &principal_b, anthropic_id, 11),
        ("a-openai", &principal_a, openai_id, 5),
        ("b-openai", &principal_b, openai_id, 17),
    ] {
        let mut event = usage_event(
            now.saturating_sub(60),
            request_id,
            upstream_id,
            "test",
            tokens,
        );
        event.principal_id = Some(principal.clone());
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock,
    ));
    for (range, steps) in [
        ("15m", &["minute"][..]),
        ("1h", &["minute", "hour"][..]),
        ("6h", &["minute", "hour"][..]),
        ("24h", &["minute", "hour"][..]),
        ("7d", &["hour"][..]),
    ] {
        for step in steps {
            let base = format!(
                "/admin/v1/dashboard/usage?range={range}&step={step}&group_by=principal&projection=totals"
            );
            let batch_uri = format!("{base}&by_provider=true&providers=openai,gemini,anthropic");
            let (status, headers, batch, _) =
                authed_json(admin_app.clone(), "GET", &batch_uri, None).await;
            assert_eq!(status, StatusCode::OK);
            let etag = headers[header::ETAG].to_str().unwrap();
            let equivalent =
                format!("{base}&by_provider=true&providers=anthropic,openai,gemini,openai");
            let (status, _, body) = authed_bytes_with_headers(
                admin_app.clone(),
                "GET",
                &equivalent,
                None,
                &[(header::IF_NONE_MATCH.as_str(), etag)],
            )
            .await;
            assert_eq!(status, StatusCode::NOT_MODIFIED);
            assert!(body.is_empty());
            for provider in ["anthropic", "openai", "gemini"] {
                let uri = format!("{base}&providers={provider}");
                let (legacy_status, _, legacy, _) =
                    authed_json(admin_app.clone(), "GET", &uri, None).await;
                assert_eq!(legacy_status, StatusCode::OK);
                assert_eq!(batch["providers"][provider]["data"], legacy, "{uri}");
            }
            assert_eq!(batch["providers"]["gemini"]["data"]["observed"], false);
            assert!(batch["providers"].get("xai").is_none());
        }
    }
    for (query, expected_error) in [
        (
            "range=15m&step=hour&group_by=principal&projection=totals&by_provider=true&providers=anthropic",
            "step_too_fine_for_range",
        ),
        (
            "range=7d&step=minute&group_by=principal&projection=totals&by_provider=true&providers=anthropic",
            "step_too_fine_for_range",
        ),
        (
            "range=7d&group_by=principal&projection=totals&by_provider=true",
            "invalid_providers",
        ),
        (
            "range=7d&group_by=model&projection=totals&by_provider=true&providers=anthropic",
            "invalid_by_provider",
        ),
    ] {
        let uri = format!("/admin/v1/dashboard/usage?{query}");
        let (status, _, body, _) = authed_json(admin_app.clone(), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(body["error"], expected_error, "{uri}");
    }
    for group_by in ["none", "model", "upstream", "principal", "provider"] {
        for (provider_query, all_tokens, a_tokens, b_tokens) in
            [("", 36, 8, 28), ("&providers=anthropic", 14, 3, 11)]
        {
            for (principal, expected_tokens) in [
                (None, all_tokens),
                (Some(principal_a.as_str()), a_tokens),
                (Some(principal_b.as_str()), b_tokens),
                (Some("unknown-principal"), 0),
            ] {
                let mut uri = format!(
                    "/admin/v1/dashboard/usage?range=1h&step=minute&group_by={group_by}{provider_query}"
                );
                if let Some(principal) = principal {
                    uri.push_str(&format!("&principal_id={principal}"));
                }
                let (full, totals) = usage_projection_pair(&admin_app, &uri).await;
                assert_usage_totals_match_full_collapse(&full, &totals);
                let total_input_tokens = totals["series"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|series| series["buckets"].as_array().unwrap())
                    .map(|bucket| bucket["input_tokens"].as_u64().unwrap())
                    .sum::<u64>();
                assert_eq!(total_input_tokens, expected_tokens, "{uri}");
                assert_eq!(full["observed"], expected_tokens > 0, "{uri}");
                if expected_tokens == 0 {
                    assert_eq!(full["series"], serde_json::json!([]), "{uri}");
                }
            }
        }
    }

    // SQLite stores this as text. It fails the typed rollup decoder if loaded.
    // The healthy provider must never decode that row.
    let update =
        "UPDATE usage_rollups_v2 SET input_tokens = ? WHERE upstream_id = ? AND principal_id = ?";
    assert_eq!(
        sqlx::query(update)
            .bind("corrupt")
            .bind(anthropic_id.to_string())
            .bind(&principal_a)
            .execute(storage.pool())
            .await
            .unwrap()
            .rows_affected(),
        2,
    );
    let batch_uri = format!(
        "/admin/v1/dashboard/usage?range=6h&step=hour&group_by=principal&projection=totals&by_provider=true&providers=anthropic,openai,gemini,xai,muse&principal_id={principal_a}"
    );
    let (status, headers, batch, _) = authed_json(admin_app.clone(), "GET", &batch_uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !headers.contains_key(header::ETAG),
        "partial responses must be retried"
    );
    assert_eq!(
        batch["providers"]["anthropic"],
        serde_json::json!({ "status": 500, "error": "storage_error" }),
    );
    assert_eq!(
        batch["providers"]["openai"]["data"]["series"][0]["buckets"][0]["input_tokens"],
        5,
    );
    assert_eq!(batch["providers"]["gemini"]["data"]["observed"], false);
    assert_eq!(batch["providers"]["xai"]["data"]["observed"], false);
    assert_eq!(batch["providers"]["muse"]["data"]["observed"], false);

    // The summary must fail on a rollup error, not emit an empty success.
    let summary_uri = "/admin/v1/dashboard/summary?range=6h&providers=anthropic";
    let (status, _, _, _) = authed_json(admin_app.clone(), "GET", summary_uri, None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

    sqlx::query(update)
        .bind(3_i64)
        .bind(anthropic_id.to_string())
        .bind(&principal_a)
        .execute(storage.pool())
        .await
        .unwrap();
    let (status, _, repaired, _) = authed_json(admin_app.clone(), "GET", &batch_uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        repaired["providers"]["anthropic"]["data"]["series"][0]["buckets"][0]["input_tokens"], 3,
        "failures must not be cached as successful empty data",
    );

    sqlx::query("DROP TABLE overview_excluded_error_rollups_v1")
        .execute(storage.pool())
        .await
        .unwrap();
    let summary_uri = "/admin/v1/dashboard/summary?range=7d&providers=anthropic";
    let usage_uri =
        "/admin/v1/dashboard/usage?range=7d&step=hour&group_by=model&providers=anthropic";
    let (summary, usage) = tokio::join!(
        authed_json(admin_app.clone(), "GET", summary_uri, None),
        authed_json(admin_app, "GET", usage_uri, None),
    );
    assert_eq!(summary.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(usage.0, StatusCode::OK);
    assert!(usage.2["observed"].as_bool().unwrap());
}

#[tokio::test]
async fn principal_validator_tracks_inventory_time_and_retention_without_new_events() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let id = Uuid::from_u128(55);
    storage
        .append_request_event(&usage_event(
            TEST_NOW_UNIX_SECS - 60,
            "inventory",
            id,
            "a",
            3,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();
    let app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock.clone(),
    ));
    let uri = "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&projection=totals&by_provider=true&providers=anthropic,openai";
    let (_, headers, data, _) = authed_json(app.clone(), "GET", uri, None).await;
    assert_eq!(data["providers"]["anthropic"]["data"]["observed"], false);
    let mut tag = headers[header::ETAG].clone();
    UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            id,
            name: "a".into(),
            kind: UpstreamKind::AnthropicOauth,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    for transition in ["inventory", "window", "prune"] {
        match transition {
            "window" => clock.advance_secs(60),
            "prune" => {
                storage
                    .prune_usage_rollups_before(TEST_NOW_UNIX_SECS, 0, 100)
                    .await
                    .unwrap();
            }
            _ => {}
        }
        let (status, headers, bytes) = authed_bytes_with_headers(
            app.clone(),
            "GET",
            uri,
            None,
            &[(header::IF_NONE_MATCH.as_str(), tag.to_str().unwrap())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{transition}");
        assert_ne!(headers[header::ETAG], tag);
        tag = headers[header::ETAG].clone();
        let result: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            result["providers"]["anthropic"]["data"]["observed"],
            transition != "prune"
        );
        for other in [
            "&principal_id=missing",
            "&upstream_id=00000000-0000-0000-0000-000000000001",
        ] {
            let (status, _, _) = authed_bytes_with_headers(
                app.clone(),
                "GET",
                &format!("{uri}{other}"),
                None,
                &[(header::IF_NONE_MATCH.as_str(), tag.to_str().unwrap())],
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
    }
}

async fn usage_etag_isolated_by_principal_filter() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let now = current_unix_secs(clock.as_ref());
    storage
        .append_request_event(&usage_event(
            now.saturating_sub(60),
            "principal-etag",
            Uuid::from_u128(1),
            "test",
            3,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    let base_uri = "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=model";
    let principal_uri = format!("{base_uri}&principal_id={}", Uuid::from_u128(0xA1));
    let (status, headers, _) = authed_bytes(admin_app.clone(), "GET", &principal_uri, None).await;
    assert_eq!(status, StatusCode::OK);
    let principal_etag = headers[header::ETAG].to_str().unwrap();
    for uri in [
        base_uri.to_owned(),
        format!("{base_uri}&principal_id=unknown"),
        format!("{base_uri}&principal_id=%22"),
    ] {
        let (status, headers, _) = authed_bytes_with_headers(
            admin_app.clone(),
            "GET",
            &uri,
            None,
            &[(header::IF_NONE_MATCH.as_str(), principal_etag)],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_ne!(
            headers[header::ETAG].to_str().unwrap(),
            principal_etag,
            "{uri}"
        );
    }
    let (status, _, body) = authed_bytes_with_headers(
        admin_app,
        "GET",
        &principal_uri,
        None,
        &[(header::IF_NONE_MATCH.as_str(), principal_etag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
}

async fn dashboard_etags_short_circuit_rollup_scans_before_response_building() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let now = current_unix_secs(clock.as_ref());
    storage
        .append_request_event(&usage_event(
            now.saturating_sub(60),
            "req-dashboard-etag",
            Uuid::from_u128(1),
            "etag-upstream",
            1,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock,
    ));
    let usage_uri = "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=model";
    let principal_uri =
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&projection=totals";
    let summary_uri = "/admin/v1/dashboard/summary?range=1h";
    let (usage_status, usage_headers, _) =
        authed_bytes(admin_app.clone(), "GET", usage_uri, None).await;
    let (summary_status, summary_headers, _) =
        authed_bytes(admin_app.clone(), "GET", summary_uri, None).await;
    let (principal_status, principal_headers, _) =
        authed_bytes(admin_app.clone(), "GET", principal_uri, None).await;
    assert_eq!(usage_status, StatusCode::OK);
    assert_eq!(summary_status, StatusCode::OK);
    assert_eq!(principal_status, StatusCode::OK);
    let principal_tag = principal_headers[header::ETAG].to_str().unwrap();
    let (status, _, body) = authed_bytes_with_headers(
        admin_app.clone(),
        "GET",
        principal_uri,
        None,
        &[(header::IF_NONE_MATCH.as_str(), principal_tag)],
    )
    .await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());
    let usage_etag = usage_headers
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .expect("usage ETag")
        .to_owned();
    let summary_etag = summary_headers
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .expect("summary ETag")
        .to_owned();
    assert!(usage_etag.starts_with("W/\"dashboard:usage:v3:"));
    assert!(summary_etag.starts_with("W/\"dashboard:summary:v4:"));
    let checkpoint: i64 =
        sqlx::query_scalar("SELECT value FROM usage_rollup_checkpoints_v1 WHERE id = 'high_water'")
            .fetch_one(storage.pool())
            .await
            .unwrap();
    let window_end = now.div_ceil(60) * 60;
    for (uri, old_etag) in [
        (
            usage_uri,
            format!(
                "W/\"dashboard:usage:1h:minute:model:all:all:all:full:{checkpoint}:{window_end}\""
            ),
        ),
        (
            summary_uri,
            format!("W/\"dashboard:summary:1h:all:{checkpoint}:{window_end}\""),
        ),
    ] {
        let (status, _, _) = authed_bytes_with_headers(
            admin_app.clone(),
            "GET",
            uri,
            None,
            &[(header::IF_NONE_MATCH.as_str(), old_etag.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "pre-upgrade ETag: {uri}");
    }
    assert_eq!(
        usage_headers
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("private, no-cache")
    );

    storage
        .append_request_event(&usage_event(
            now.saturating_sub(30),
            "req-dashboard-etag-next",
            Uuid::from_u128(1),
            "etag-upstream",
            2,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();
    let (status, _, _) = authed_bytes_with_headers(
        admin_app.clone(),
        "GET",
        principal_uri,
        None,
        &[(header::IF_NONE_MATCH.as_str(), principal_tag)],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (usage_status, refreshed_usage_headers, _) = authed_bytes_with_headers(
        admin_app.clone(),
        "GET",
        usage_uri,
        None,
        &[(header::IF_NONE_MATCH.as_str(), usage_etag.as_str())],
    )
    .await;
    let (summary_status, refreshed_summary_headers, _) = authed_bytes_with_headers(
        admin_app.clone(),
        "GET",
        summary_uri,
        None,
        &[(header::IF_NONE_MATCH.as_str(), summary_etag.as_str())],
    )
    .await;
    assert_eq!(usage_status, StatusCode::OK);
    assert_eq!(summary_status, StatusCode::OK);
    let refreshed_usage_etag = refreshed_usage_headers
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .expect("refreshed usage ETag")
        .to_owned();
    let refreshed_summary_etag = refreshed_summary_headers
        .get(header::ETAG)
        .and_then(|value| value.to_str().ok())
        .expect("refreshed summary ETag")
        .to_owned();
    assert_ne!(refreshed_usage_etag, usage_etag);
    assert_ne!(refreshed_summary_etag, summary_etag);

    sqlx::query("DROP TABLE usage_rollups_v2")
        .execute(storage.pool())
        .await
        .unwrap();
    let (usage_status, usage_headers, usage_body) = authed_bytes_with_headers(
        admin_app.clone(),
        "GET",
        usage_uri,
        None,
        &[(
            header::IF_NONE_MATCH.as_str(),
            refreshed_usage_etag.as_str(),
        )],
    )
    .await;
    assert_eq!(usage_status, StatusCode::NOT_MODIFIED);
    assert!(usage_body.is_empty());
    assert_eq!(
        usage_headers
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok()),
        Some(refreshed_usage_etag.as_str())
    );

    let (summary_status, _, summary_body) = authed_bytes_with_headers(
        admin_app,
        "GET",
        summary_uri,
        None,
        &[(
            header::IF_NONE_MATCH.as_str(),
            refreshed_summary_etag.as_str(),
        )],
    )
    .await;
    assert_eq!(summary_status, StatusCode::NOT_MODIFIED);
    assert!(summary_body.is_empty());
}

async fn usage_returns_200_grouped_by_principal() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));

    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=principal",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["group_by"], "principal");
}

async fn usage_totals_projection_preserves_full_series_totals() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(10);
    let now = current_unix_secs(clock.as_ref());

    let mut older = usage_event(
        now.saturating_sub(120),
        "req-totals-older",
        upstream_id,
        "target-upstream",
        3,
    );
    older.cost_usd_micros = Some(15);
    older.cost_input_micros = Some(1);
    older.cost_output_micros = Some(2);
    older.cost_cache_creation_5m_micros = Some(3);
    older.cost_cache_creation_1h_micros = Some(4);
    older.cost_cache_read_micros = Some(5);
    storage.append_request_event(&older).await.unwrap();

    let mut newer = usage_event(
        now.saturating_sub(60),
        "req-totals-newer",
        upstream_id,
        "target-upstream",
        7,
    );
    newer.status = 500;
    newer.cost_usd_micros = Some(10);
    newer.cost_input_micros = Some(2);
    newer.cost_output_micros = Some(3);
    newer.cost_cache_creation_5m_micros = Some(0);
    newer.cost_cache_creation_1h_micros = Some(0);
    newer.cost_cache_read_micros = Some(5);
    newer.duration_ms = 25;
    storage.append_request_event(&newer).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    let (full_status, _, full, _) = authed_json(
        admin_app.clone(),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal",
        None,
    )
    .await;
    let (totals_status, _, totals, _) = authed_json(
        admin_app,
        "GET",
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&projection=totals",
        None,
    )
    .await;

    assert_eq!(full_status, StatusCode::OK);
    assert_eq!(totals_status, StatusCode::OK);
    assert_usage_totals_match_full_collapse(&full, &totals);
    assert!(
        full["series"][0]["buckets"].as_array().unwrap().len() > 1,
        "the default response must retain its dense full-series contract"
    );
}

async fn usage_totals_projection_preserves_components_across_rollup_lag() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(11);
    let now = current_unix_secs(clock.as_ref());

    let mut rolled = usage_event(
        now.saturating_sub(120),
        "req-totals-lag-rolled",
        upstream_id,
        "target-upstream",
        1,
    );
    rolled.cost_usd_micros = Some(10);
    rolled.cost_input_micros = Some(1);
    rolled.cost_output_micros = Some(2);
    rolled.cost_cache_creation_5m_micros = Some(3);
    rolled.cost_cache_creation_1h_micros = Some(4);
    rolled.cost_cache_read_micros = Some(0);
    storage.append_request_event(&rolled).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock.clone(),
    ));
    let uri = "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal";
    let (baseline_full, baseline_totals) = usage_projection_pair(&admin_app, uri).await;
    assert_usage_totals_match_full_collapse(&baseline_full, &baseline_totals);
    assert_usage_bucket_fields(
        &baseline_totals["series"][0]["buckets"][0],
        &[
            ("request_count", 1),
            ("input_tokens", 1),
            ("virtual_cost_micros", 10),
            ("cost_input_micros", 1),
            ("cost_output_micros", 2),
            ("cost_cache_creation_5m_micros", 3),
            ("cost_cache_creation_1h_micros", 4),
            ("cost_cache_read_micros", 0),
        ],
    );

    let mut unrolled = rolled.clone();
    unrolled.request_id = "req-totals-lag-unrolled".to_owned();
    unrolled.event_id = Some("event-req-totals-lag-unrolled".to_owned());
    unrolled.ts_ms = Some(now.saturating_sub(1) * 1_000);
    unrolled.cost_usd_micros = Some(5);
    unrolled.cost_input_micros = Some(5);
    unrolled.cost_output_micros = Some(0);
    unrolled.cost_cache_creation_5m_micros = Some(0);
    unrolled.cost_cache_creation_1h_micros = Some(0);
    unrolled.cost_cache_read_micros = Some(0);
    storage.append_request_event(&unrolled).await.unwrap();
    clock.advance_secs(60);

    let (live_full, live_totals) = usage_projection_pair(&admin_app, uri).await;
    assert_usage_totals_match_full_collapse(&live_full, &live_totals);
    assert_usage_bucket_fields(
        &live_totals["series"][0]["buckets"][0],
        &[
            ("request_count", 1),
            ("input_tokens", 1),
            ("virtual_cost_micros", 10),
            ("cost_input_micros", 1),
            ("cost_output_micros", 2),
            ("cost_cache_creation_5m_micros", 3),
            ("cost_cache_creation_1h_micros", 4),
            ("cost_cache_read_micros", 0),
        ],
    );

    storage.rollup_usage_once().await.unwrap();
    clock.advance_secs(60);
    let (caught_up_full, caught_up_totals) = usage_projection_pair(&admin_app, uri).await;
    assert_usage_totals_match_full_collapse(&caught_up_full, &caught_up_totals);
    assert_usage_bucket_fields(
        &caught_up_totals["series"][0]["buckets"][0],
        &[
            ("request_count", 2),
            ("input_tokens", 2),
            ("virtual_cost_micros", 15),
            ("cost_input_micros", 6),
            ("cost_output_micros", 2),
            ("cost_cache_creation_5m_micros", 3),
            ("cost_cache_creation_1h_micros", 4),
            ("cost_cache_read_micros", 0),
        ],
    );
}

async fn usage_totals_projection_preserves_recorded_zero_components_across_rollups() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(15);
    let now = current_unix_secs(clock.as_ref());

    let rolled = usage_event(
        now.saturating_sub(120),
        "req-totals-zero-rolled",
        upstream_id,
        "target-upstream",
        1,
    );
    storage.append_request_event(&rolled).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let mut zero_tail = rolled.clone();
    zero_tail.request_id = "req-totals-zero-tail".to_owned();
    zero_tail.event_id = Some("event-req-totals-zero-tail".to_owned());
    zero_tail.ts_ms = Some(now.saturating_sub(1) * 1_000);
    zero_tail.cost_input_micros = Some(0);
    zero_tail.cost_output_micros = Some(0);
    zero_tail.cost_cache_creation_5m_micros = Some(0);
    zero_tail.cost_cache_creation_1h_micros = Some(0);
    zero_tail.cost_cache_read_micros = Some(0);
    storage.append_request_event(&zero_tail).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    let (full, totals) = usage_projection_pair(
        &admin_app,
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal",
    )
    .await;
    assert_usage_totals_match_full_collapse(&full, &totals);
    assert_usage_bucket_fields(
        &totals["series"][0]["buckets"][0],
        &[
            ("request_count", 2),
            ("input_tokens", 2),
            ("virtual_cost_micros", 0),
            ("cost_input_micros", 0),
            ("cost_output_micros", 0),
            ("cost_cache_creation_5m_micros", 0),
            ("cost_cache_creation_1h_micros", 0),
            ("cost_cache_read_micros", 0),
        ],
    );
}

async fn usage_totals_projection_matches_upstream_filter_and_empty_transition() {
    let clock = Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS));
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let target_upstream_id = Uuid::from_u128(12);
    let other_upstream_id = Uuid::from_u128(13);
    let initially_empty_upstream_id = Uuid::from_u128(14);
    let now = current_unix_secs(clock.as_ref());

    let mut target = usage_event(
        now.saturating_sub(120),
        "req-totals-filter-target",
        target_upstream_id,
        "target-upstream",
        3,
    );
    target.output_tokens = Some(5);
    target.cache_creation_input_tokens = Some(7);
    target.cache_read_input_tokens = Some(11);
    target.cost_usd_micros = Some(15);
    target.cost_input_micros = Some(1);
    target.cost_output_micros = Some(2);
    target.cost_cache_creation_5m_micros = Some(3);
    target.cost_cache_creation_1h_micros = Some(4);
    target.cost_cache_read_micros = Some(5);
    storage.append_request_event(&target).await.unwrap();

    let mut other = usage_event(
        now.saturating_sub(60),
        "req-totals-filter-other",
        other_upstream_id,
        "other-upstream",
        100,
    );
    other.principal_id = Some(Uuid::from_u128(0xB1).to_string());
    other.cost_usd_micros = Some(100);
    other.cost_input_micros = Some(100);
    storage.append_request_event(&other).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock.clone(),
    ));
    let target_uri = format!(
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&upstream_id={target_upstream_id}"
    );
    let (target_full, target_totals) = usage_projection_pair(&admin_app, target_uri.as_str()).await;
    assert_usage_totals_match_full_collapse(&target_full, &target_totals);
    assert_eq!(target_totals["series"].as_array().unwrap().len(), 1);
    assert_eq!(
        target_totals["series"][0]["key"],
        Uuid::from_u128(0xA1).to_string()
    );
    assert_usage_bucket_fields(
        &target_totals["series"][0]["buckets"][0],
        &[
            ("request_count", 1),
            ("input_tokens", 3),
            ("output_tokens", 5),
            ("cache_creation_input_tokens", 7),
            ("cache_read_input_tokens", 11),
            ("virtual_cost_micros", 15),
            ("cost_input_micros", 1),
            ("cost_output_micros", 2),
            ("cost_cache_creation_5m_micros", 3),
            ("cost_cache_creation_1h_micros", 4),
            ("cost_cache_read_micros", 5),
        ],
    );

    let empty_uri = format!(
        "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&upstream_id={initially_empty_upstream_id}"
    );
    let (empty_full, empty_totals) = usage_projection_pair(&admin_app, empty_uri.as_str()).await;
    assert_usage_totals_match_full_collapse(&empty_full, &empty_totals);
    assert_eq!(empty_totals["observed"], false);
    assert!(empty_totals["series"].as_array().unwrap().is_empty());

    let mut newly_observed = usage_event(
        now.saturating_sub(1),
        "req-totals-filter-new",
        initially_empty_upstream_id,
        "new-upstream",
        17,
    );
    newly_observed.principal_id = Some(Uuid::from_u128(0xB2).to_string());
    newly_observed.cost_usd_micros = Some(9);
    newly_observed.cost_input_micros = Some(9);
    storage.append_request_event(&newly_observed).await.unwrap();
    storage.rollup_usage_once().await.unwrap();
    clock.advance_secs(60);

    let (observed_full, observed_totals) =
        usage_projection_pair(&admin_app, empty_uri.as_str()).await;
    assert_usage_totals_match_full_collapse(&observed_full, &observed_totals);
    assert_eq!(observed_totals["observed"], true);
    assert_eq!(
        observed_totals["series"][0]["key"],
        Uuid::from_u128(0xB2).to_string()
    );
    assert_usage_bucket_fields(
        &observed_totals["series"][0]["buckets"][0],
        &[
            ("request_count", 1),
            ("input_tokens", 17),
            ("virtual_cost_micros", 9),
            ("cost_input_micros", 9),
        ],
    );
}

async fn usage_rejects_invalid_projection() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));

    let (status, _, _) = authed_bytes(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=principal&projection=dense",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

async fn usage_rejects_invalid_group_by() {
    let (_dir, storage) = temp_storage().await;
    let state = test_state(Config::default(), Some(storage));

    let (status, _, _) = authed_bytes(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=bogus",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

async fn usage_filters_by_upstream_id() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(1);
    let other_upstream_id = Uuid::from_u128(2);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(3_600);

    storage
        .append_request_event(&usage_event(
            bucket_ts,
            "req-target",
            upstream_id,
            "target-upstream",
            3,
        ))
        .await
        .unwrap();
    storage
        .append_request_event(&usage_event(
            bucket_ts,
            "req-other",
            other_upstream_id,
            "other-upstream",
            7,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        &format!("/admin/v1/dashboard/usage?range=24h&group_by=model&upstream_id={upstream_id}"),
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let series = body["series"].as_array().expect("series array");
    assert_eq!(series.len(), 1);
    assert_eq!(series[0]["key"], "claude-sonnet-4-5");
    let input_tokens = series[0]["buckets"]
        .as_array()
        .expect("buckets array")
        .iter()
        .map(|bucket| bucket["input_tokens"].as_u64().unwrap_or_default())
        .sum::<u64>();
    assert_eq!(input_tokens, 3);
}

async fn usage_principal_enriches_mixed_legacy_and_component_costs() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(3);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(60);

    let mut modern = usage_event(
        bucket_ts,
        "req-principal-modern",
        upstream_id,
        "target-upstream",
        1,
    );
    let principal = Uuid::from_u128(0xA2).to_string();
    modern.principal_id = Some(principal.clone());
    modern.source_kind = Some("renewal".to_owned());
    modern.cost_usd_micros = Some(15);
    modern.cost_input_micros = Some(1);
    modern.cost_output_micros = Some(2);
    modern.cost_cache_creation_5m_micros = Some(3);
    modern.cost_cache_creation_1h_micros = Some(4);
    modern.cost_cache_read_micros = Some(5);
    storage.append_request_event(&modern).await.unwrap();

    let mut legacy = usage_event(
        bucket_ts + 1,
        "req-principal-legacy",
        upstream_id,
        "target-upstream",
        1,
    );
    // Legacy rows record only a total cost; both rows share one canonical UUID
    // principal so the mixed total enriches with the modern row's components.
    legacy.principal_id = Some(principal.clone());
    legacy.cost_usd_micros = Some(10);
    storage.append_request_event(&legacy).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=principal",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let principal = normalize_usage_rollup_dimension(Some(principal.as_str()));
    let series = body["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|series| series["key"].as_str() == Some(principal.as_str()))
        .expect("normalized principal series");
    let bucket = series["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["virtual_cost_micros"] == 25)
        .expect("cost-bearing bucket");
    assert_eq!(bucket["cost_input_micros"], 1);
    assert_eq!(bucket["cost_output_micros"], 2);
    assert_eq!(bucket["cost_cache_creation_5m_micros"], 3);
    assert_eq!(bucket["cost_cache_creation_1h_micros"], 4);
    assert_eq!(bucket["cost_cache_read_micros"], 5);
}

async fn usage_principal_preserves_recorded_zero_component_costs() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(4);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(60);
    let mut event = usage_event(
        bucket_ts,
        "req-principal-zero",
        upstream_id,
        "target-upstream",
        1,
    );
    // NULL principal ids are bucketed as "unknown" and still aggregate costs.
    event.principal_id = None;
    event.cost_input_micros = Some(0);
    event.cost_output_micros = Some(0);
    event.cost_cache_creation_5m_micros = Some(0);
    event.cost_cache_creation_1h_micros = Some(0);
    event.cost_cache_read_micros = Some(0);
    storage.append_request_event(&event).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=principal",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["series"][0]["key"], "unknown");
    let bucket = body["series"][0]["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["request_count"] == 1)
        .expect("observed bucket");
    assert_eq!(bucket["cost_input_micros"], 0);
    assert_eq!(bucket["cost_output_micros"], 0);
    assert_eq!(bucket["cost_cache_creation_5m_micros"], 0);
    assert_eq!(bucket["cost_cache_creation_1h_micros"], 0);
    assert_eq!(bucket["cost_cache_read_micros"], 0);
}

async fn usage_principal_preserves_components_when_request_events_are_ahead() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(5);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(60);
    let mut rolled = usage_event(
        bucket_ts,
        "req-principal-rolled",
        upstream_id,
        "target-upstream",
        1,
    );
    rolled.cost_usd_micros = Some(10);
    rolled.cost_input_micros = Some(10);
    rolled.cost_output_micros = Some(0);
    rolled.cost_cache_creation_5m_micros = Some(0);
    rolled.cost_cache_creation_1h_micros = Some(0);
    rolled.cost_cache_read_micros = Some(0);
    storage.append_request_event(&rolled).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let mut unrolled = rolled.clone();
    unrolled.request_id = "req-principal-unrolled".to_owned();
    unrolled.event_id = Some("event-req-principal-unrolled".to_owned());
    unrolled.ts_ms = Some((bucket_ts + 1) * 1_000);
    unrolled.cost_usd_micros = Some(5);
    unrolled.cost_input_micros = Some(5);
    storage.append_request_event(&unrolled).await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=principal",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let bucket = body["series"][0]["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["virtual_cost_micros"] == 10)
        .expect("rolled bucket");
    let bucket = bucket.as_object().unwrap();
    assert_eq!(bucket["cost_input_micros"], 10);
    assert_eq!(bucket["cost_output_micros"], 0);
    assert_eq!(bucket["cost_cache_creation_5m_micros"], 0);
    assert_eq!(bucket["cost_cache_creation_1h_micros"], 0);
    assert_eq!(bucket["cost_cache_read_micros"], 0);
}

async fn usage_principal_totals_returns_all_principals_with_component_costs_beyond_top_5_and_20() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let now = current_unix_secs(clock.as_ref());

    let mut principal_ids = Vec::new();
    for index in 0..25_u128 {
        let principal = Uuid::from_u128(0x1000 + index).to_string();
        principal_ids.push(principal.clone());
        let mut event = usage_event(
            now.saturating_sub(60),
            &format!("req-principal-cost-{index}"),
            Uuid::from_u128(0x20),
            "principal-cost-upstream",
            index as u64 + 1,
        );
        event.principal_id = Some(principal);
        let cost = 1_000 + index as i64 * 100;
        event.cost_usd_micros = Some(cost);
        event.cost_input_micros = Some(cost);
        event.cost_output_micros = Some(0);
        event.cost_cache_creation_5m_micros = Some(0);
        event.cost_cache_creation_1h_micros = Some(0);
        event.cost_cache_read_micros = Some(0);
        storage.append_request_event(&event).await.unwrap();
        if index % 2 == 1 {
            let mut unpriced = usage_event(
                now.saturating_sub(60),
                &format!("req-principal-unpriced-{index}"),
                Uuid::from_u128(0x20),
                "principal-cost-upstream",
                1,
            );
            unpriced.principal_id = event.principal_id.clone();
            unpriced.cost_usd_micros = None;
            storage.append_request_event(&unpriced).await.unwrap();
        }
    }
    storage.rollup_usage_once().await.unwrap();

    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    for (projection, expected_len, expected_truncated) in [
        ("totals", 25_usize, None::<u64>),
        ("full", 20_usize, Some(5_u64)),
    ] {
        let uri = format!(
            "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal&projection={projection}"
        );
        let (status, _, body, _) = authed_json(admin_app.clone(), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{projection}");
        let series = body["series"].as_array().unwrap();
        assert_eq!(series.len(), expected_len, "{projection}");
        assert_eq!(
            body["truncated_series_count"].as_u64(),
            expected_truncated,
            "{projection}"
        );
        for item in series {
            let index = principal_ids
                .iter()
                .position(|principal| item["key"] == principal.as_str())
                .expect("known principal");
            let unpriced = index as u64 % 2;
            let bucket = item["buckets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|bucket| bucket["request_count"].as_u64().unwrap() > 0)
                .expect("principal request bucket");
            assert_eq!(
                bucket["pricing_completeness"],
                if unpriced == 0 { "priced" } else { "partial" },
                "{projection}"
            );
            assert_eq!(bucket["request_count"], 1 + unpriced, "{projection}");
            assert_eq!(bucket["priced_request_count"], 1, "{projection}");
            assert_eq!(bucket["unpriced_request_count"], unpriced, "{projection}");
            assert_eq!(bucket["unmetered_request_count"], 0, "{projection}");
            for field in [
                "cost_input_micros",
                "cost_output_micros",
                "cost_cache_creation_5m_micros",
                "cost_cache_creation_1h_micros",
                "cost_cache_read_micros",
            ] {
                assert!(bucket[field].as_u64().is_some(), "{projection} {field}");
            }
        }
    }
}

async fn usage_non_principal_grouping_does_not_expose_component_costs() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(6);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(60);
    let mut event = usage_event(
        bucket_ts,
        "req-model-components",
        upstream_id,
        "target-upstream",
        1,
    );
    event.cost_usd_micros = Some(1);
    event.cost_input_micros = Some(1);
    event.cost_output_micros = Some(0);
    event.cost_cache_creation_5m_micros = Some(0);
    event.cost_cache_creation_1h_micros = Some(0);
    event.cost_cache_read_micros = Some(0);
    storage.append_request_event(&event).await.unwrap();
    storage.rollup_usage_once().await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=model",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    let bucket = body["series"][0]["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|bucket| bucket["request_count"] == 1)
        .expect("observed bucket")
        .as_object()
        .unwrap();
    assert!(!bucket.contains_key("cost_input_micros"));
    assert!(!bucket.contains_key("cost_output_micros"));
    assert!(!bucket.contains_key("cost_cache_creation_5m_micros"));
    assert!(!bucket.contains_key("cost_cache_creation_1h_micros"));
    assert!(!bucket.contains_key("cost_cache_read_micros"));
}

async fn summary_error_rate_excludes_client_navigation_statuses() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(1);
    let bucket_ts = current_unix_secs(clock.as_ref()).saturating_sub(60);

    for (index, status) in [200, 401, 403, 404, 500].into_iter().enumerate() {
        let mut event = usage_event(
            bucket_ts,
            &format!("req-status-{status}"),
            upstream_id,
            "target-upstream",
            index as u64,
        );
        event.status = status;
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();

    let state = test_state_with_clock(Config::default(), Some(storage), clock);
    let (status, _, body, _) = authed_json(
        app(state),
        "GET",
        "/admin/v1/dashboard/summary?range=1h",
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["totals"]["request_count"], 5);
    assert_eq!(body["totals"]["error_count"], 1);
    assert_eq!(body["totals"]["error_rate"], 0.2);
}

async fn summary_counts_failed_websocket_sessions_as_errors() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    for (request_id, error_code) in [
        ("live-ok", None),
        ("live-client-left", Some("client_closed_request")),
        ("live-provider-failed", Some("upstream_5xx")),
        ("live-limit", Some("limit_exceeded")),
    ] {
        let mut event = usage_event(
            TEST_NOW_UNIX_SECS - 120,
            request_id,
            Uuid::from_u128(0x130004),
            "live",
            0,
        );
        event.status = 101;
        event.error_code = error_code.map(str::to_owned);
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    for range in ["1h", "24h"] {
        let uri = format!("/admin/v1/dashboard/summary?range={range}");
        let (status, _, body, _) = authed_json(admin_app.clone(), "GET", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(body["totals"]["request_count"], 4, "{uri}");
        assert_eq!(body["totals"]["error_count"], 2, "{uri}");
        assert_eq!(body["totals"]["error_rate"], 0.5, "{uri}");
    }
}

async fn summary_captured_provider_scope_matches_global_error_oracle() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let openai_id = Uuid::from_u128(0x130001);
    let gemini_id = Uuid::from_u128(0x130002);
    let second_gemini_id = Uuid::from_u128(0x130003);
    for (id, name, kind) in [
        (openai_id, "captured-openai", UpstreamKind::OpenaiOauth),
        (gemini_id, "captured-gemini", UpstreamKind::GeminiOauth),
        (
            second_gemini_id,
            "captured-gemini-second",
            UpstreamKind::GeminiOauth,
        ),
    ] {
        UpstreamStore::create(
            storage.as_ref(),
            UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id,
                name: name.to_owned(),
                kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
    }
    let event_ts = TEST_NOW_UNIX_SECS - 120;
    // Sanitized status/provider oracle from dashboard/findings.md F2 in the
    // 2026-11-15 captured QA: OpenAI 200/400, Gemini 200/403/403.
    // Summary excludes both 403s; usage deliberately retains all HTTP errors.
    for (request_id, upstream_id, upstream_name, status) in [
        ("openai-ok", openai_id, "captured-openai", 200),
        ("openai-model-rejected", openai_id, "captured-openai", 400),
        ("gemini-count-tokens", gemini_id, "captured-gemini", 200),
        ("gemini-tos-rejected", gemini_id, "captured-gemini", 403),
        (
            "gemini-profile-rejected",
            second_gemini_id,
            "captured-gemini-second",
            403,
        ),
    ] {
        let mut event = usage_event(event_ts, request_id, upstream_id, upstream_name, 0);
        event.status = status;
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));

    // Check usage independently before the summary regression can fail.
    for (range, step) in [("1h", "minute"), ("24h", "hour")] {
        for (scope, requests, errors) in [
            ("", 5, 3),
            ("&providers=openai,gemini", 5, 3),
            ("&providers=openai", 2, 1),
            ("&providers=gemini", 3, 2),
            ("&providers=anthropic", 0, 0),
        ] {
            let uri =
                format!("/admin/v1/dashboard/usage?range={range}&step={step}&group_by=none{scope}");
            let (full, totals) = usage_projection_pair(&admin_app, &uri).await;
            assert_usage_totals_match_full_collapse(&full, &totals);
            for (field, expected) in [("request_count", requests), ("error_count", errors)] {
                let actual = totals["series"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|series| series["buckets"].as_array().unwrap())
                    .map(|bucket| bucket[field].as_u64().unwrap())
                    .sum::<u64>();
                assert_eq!(actual, expected, "{uri}: {field}");
            }
        }
    }

    for (range, step, width, bucket_count) in [("1h", "minute", 60, 60), ("24h", "hour", 3600, 24)]
    {
        for (scope, requests, errors, error_rate) in [
            ("", 5, 1, 0.2),
            ("&providers=openai", 2, 1, 0.5),
            ("&providers=gemini", 3, 0, 0.0),
            ("&providers=openai,gemini", 5, 1, 0.2),
            ("&providers=anthropic", 0, 0, 0.0),
        ] {
            let uri = format!("/admin/v1/dashboard/summary?range={range}{scope}");
            let (status, _, body, _) = authed_json(admin_app.clone(), "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(body["step"], step, "{uri}");
            assert_eq!(body["totals"]["request_count"], requests, "{uri}");
            assert_eq!(body["totals"]["error_count"], errors, "{uri}");
            assert_eq!(body["totals"]["error_rate"], error_rate, "{uri}");
            assert_eq!(body["observed"], requests > 0, "{uri}");
            assert_summary_scope_buckets(&body, width, bucket_count, event_ts, requests, errors);
        }
    }
}

async fn summary_anthropic_without_excluded_statuses_is_unchanged() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(0x130004);
    UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: upstream_id,
            name: "healthy-anthropic".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    let event_ts = TEST_NOW_UNIX_SECS - 120;
    for status in [200, 400, 500] {
        let mut event = usage_event(
            event_ts,
            &format!("anthropic-control-{status}"),
            upstream_id,
            "healthy-anthropic",
            0,
        );
        event.status = status;
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    for (range, step, width, bucket_count) in [("1h", "minute", 60, 60), ("24h", "hour", 3600, 24)]
    {
        for scope in ["", "&providers=anthropic"] {
            let uri = format!("/admin/v1/dashboard/summary?range={range}{scope}");
            let (status, _, body, _) = authed_json(admin_app.clone(), "GET", &uri, None).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(body["step"], step, "{uri}");
            assert_eq!(body["totals"]["request_count"], 3, "{uri}");
            assert_eq!(body["totals"]["error_count"], 2, "{uri}");
            assert_eq!(body["totals"]["error_rate"], 2.0 / 3.0, "{uri}");
            assert_eq!(body["observed"], true, "{uri}");
            assert_summary_scope_buckets(&body, width, bucket_count, event_ts, 3, 2);
        }
    }
}

fn assert_summary_scope_buckets(
    body: &Value,
    width: u64,
    bucket_count: usize,
    event_ts: u64,
    requests: u64,
    errors: u64,
) {
    let window_end = TEST_NOW_UNIX_SECS.div_ceil(width) * width;
    let window_start = window_end - bucket_count as u64 * width;
    assert_eq!(body["window_start_unix_secs"], window_start);
    assert_eq!(body["window_end_unix_secs"], window_end);
    let buckets = body["sparkline"]["buckets"].as_array().unwrap();
    assert_eq!(buckets.len(), bucket_count);
    let event_bucket = event_ts / width * width;
    for (index, bucket) in buckets.iter().enumerate() {
        let start = window_start + index as u64 * width;
        assert_eq!(bucket["bucket_start_unix_secs"], start);
        let occupied = start == event_bucket;
        assert_eq!(bucket["request_count"], if occupied { requests } else { 0 });
        assert_eq!(bucket["error_count"], if occupied { errors } else { 0 });
    }
}

async fn usage_503_when_storage_missing() {
    let state = config_admin_common::test_state_without_storage();
    let (status, _, _) = authed_bytes(
        app(state),
        "GET",
        "/admin/v1/dashboard/usage?range=1h&group_by=model",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// Diagnostics are log-only. Whether supplied to storage or taken out first,
/// they must not affect relational rollups or principal cost components.
async fn usage_is_unchanged_when_diagnostics_are_taken_before_storage() {
    const USAGE_URI: &str = "/admin/v1/dashboard/usage?range=1h&step=minute&group_by=principal";

    let clock = test_clock();
    let now = current_unix_secs(clock.as_ref());
    let upstream_id = Uuid::from_u128(16);
    let events = [(60_u64, 60_i64), (120, 120)].map(|(age, cost)| {
        let mut event = usage_event(
            now.saturating_sub(age),
            &format!("req-strip-{age}"),
            upstream_id,
            "strip-upstream",
            age,
        );
        event.cost_usd_micros = Some(cost * 10);
        event.cost_input_micros = Some(cost);
        event.cost_output_micros = Some(cost * 2);
        event.cost_cache_creation_5m_micros = Some(0);
        event.cost_cache_creation_1h_micros = Some(0);
        event.cost_cache_read_micros = Some(cost * 7);
        event.routing_trace = Some(cc_lb_routing_trace::RoutingTrace::default());
        event.cache_control_message_indices = vec![1, 3];
        event.iterations = Some(serde_json::json!([{ "input_tokens": age }]));
        event.internal_errors = vec![cc_lb_domain::InternalError::default()];
        event
    });

    let (_full_dir, full_storage) = temp_storage_with_clock(clock.clone()).await;
    for event in &events {
        full_storage.append_request_event(event).await.unwrap();
    }
    full_storage.rollup_usage_once().await.unwrap();
    let (status, _, baseline, _) = authed_json(
        app(test_state_with_clock(
            Config::default(),
            Some(Arc::clone(&full_storage)),
            clock.clone(),
        )),
        "GET",
        USAGE_URI,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_stripped_dir, stripped_storage) = temp_storage_with_clock(clock.clone()).await;
    for event in &events {
        let mut event = event.clone();
        let diagnostics = cc_lb_request_log::RequestDiagnostics::take_from(&mut event);
        assert!(diagnostics.routing_trace.is_some());
        assert!(event.routing_trace.is_none());
        stripped_storage.append_request_event(&event).await.unwrap();
    }
    stripped_storage.rollup_usage_once().await.unwrap();
    let (status, _, stripped_usage, _) = authed_json(
        app(test_state_with_clock(
            Config::default(),
            Some(stripped_storage),
            clock.clone(),
        )),
        "GET",
        USAGE_URI,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stripped_usage, baseline, "taking diagnostics changed usage");
}

#[tokio::test]
async fn dashboard_semantics_version_invalidates_old_etags_without_new_traffic() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    storage
        .append_request_event(&usage_event(
            TEST_NOW_UNIX_SECS - 60,
            "pricing-legacy-validator",
            Uuid::from_u128(1),
            "test",
            0,
        ))
        .await
        .unwrap();
    storage.rollup_usage_once().await.unwrap();
    let checkpoint = storage.usage_rollup_revision().await.unwrap();
    sqlx::query(
        "UPDATE usage_rollups_v2 SET priced_event_count = 0, \
         unpriced_event_count = 0, unmetered_event_count = 0",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage.clone()),
        clock,
    ));
    let mut validators = Vec::new();
    for uri in [
        "/admin/v1/dashboard/summary?range=1h",
        "/admin/v1/dashboard/usage?range=1h&group_by=model",
        "/admin/v1/dashboard/usage?range=1h&group_by=model&projection=totals",
    ] {
        let (status, headers, body, _) = authed_json(admin_app.clone(), "GET", uri, None).await;
        assert_eq!(status, StatusCode::OK);
        let completeness = if uri.contains("/summary") {
            &body["totals"]["pricing_completeness"]
        } else {
            &body["series"][0]["buckets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|bucket| bucket["request_count"] == 1)
                .unwrap()["pricing_completeness"]
        };
        assert_eq!(completeness, "unknown", "{uri}");
        let etag = headers[header::ETAG].to_str().unwrap().to_owned();
        let semantics_version = if uri.contains("/summary") {
            ":v4:"
        } else {
            ":v3:"
        };
        assert!(etag.contains(semantics_version), "{etag}");
        validators.push((uri, etag));
    }
    storage.rollup_usage_once().await.unwrap();
    assert_eq!(storage.usage_rollup_revision().await.unwrap(), checkpoint);
    for (uri, current_etag) in validators {
        let previous_etag = if uri.contains("/summary") {
            current_etag.replacen(":v4:", ":v3:", 1)
        } else {
            current_etag.replacen(":v3:", ":v2:", 1)
        };
        let (status, headers, bytes) = authed_bytes_with_headers(
            admin_app.clone(),
            "GET",
            uri,
            None,
            &[(header::IF_NONE_MATCH.as_str(), previous_etag.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers[header::ETAG].to_str().unwrap(), current_etag);
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let bucket = if uri.contains("/summary") {
            &body["totals"]
        } else {
            body["series"][0]["buckets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|bucket| bucket["request_count"] == 1)
                .unwrap()
        };
        assert_eq!(bucket["pricing_completeness"], "unknown", "{uri}");
        assert_eq!(bucket["priced_request_count"], 0, "{uri}");
        assert_eq!(bucket["unpriced_request_count"], 0, "{uri}");
        let (status, headers, bytes) = authed_bytes_with_headers(
            admin_app.clone(),
            "GET",
            uri,
            None,
            &[(header::IF_NONE_MATCH.as_str(), current_etag.as_str())],
        )
        .await;
        assert_eq!(status, StatusCode::NOT_MODIFIED, "{uri}");
        assert_eq!(headers[header::ETAG].to_str().unwrap(), current_etag);
        assert!(bytes.is_empty(), "{uri}");
    }
}

#[tokio::test]
async fn mixed_and_legacy_pricing_preserve_full_totals_parity_with_filters() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(0x1280);
    UpstreamStore::create(
        storage.as_ref(),
        UpstreamCreate {
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            id: upstream_id,
            name: "pricing-upstream".to_owned(),
            kind: UpstreamKind::AnthropicOauth,
            base_url: None,
            api_key_ciphertext: None,
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            api_key_access: None,
        },
    )
    .await
    .unwrap();
    for (index, (model, tokens, cost)) in [
        ("priced", 5, Some(10)),
        ("known-zero", 5, Some(0)),
        ("unpriced", 5, None),
        ("unmetered", 0, None),
        ("mixed", 5, Some(10)),
        ("mixed", 5, None),
        ("legacy-unknown", 5, None),
        ("legacy-partial", 5, Some(10)),
        ("legacy-zero", 0, None),
        ("legacy-cache-write", 0, None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = usage_event(
            TEST_NOW_UNIX_SECS - (index as u64 + 1) * 60,
            &format!("pricing-{index}"),
            upstream_id,
            "pricing-upstream",
            tokens,
        );
        event.model = Some(model.to_owned());
        event.cost_usd_micros = cost;
        if model == "legacy-cache-write" {
            event.cache_write_input_tokens = Some(7);
            event.cache_write_input_tokens_30m = Some(3);
            event.cache_write_input_tokens_12h = Some(4);
        }
        storage.append_request_event(&event).await.unwrap();
    }
    // A second upstream/principal must never leak into the filtered counts.
    let mut excluded = usage_event(
        TEST_NOW_UNIX_SECS - 60,
        "pricing-excluded",
        Uuid::from_u128(0x1281),
        "excluded",
        999,
    );
    excluded.principal_id = Some("excluded-principal".to_owned());
    storage.append_request_event(&excluded).await.unwrap();
    storage.rollup_usage_once().await.unwrap();
    sqlx::query(
        "UPDATE usage_rollups_v2 SET priced_event_count = 0, \
         unpriced_event_count = 0, unmetered_event_count = 0 WHERE model LIKE 'legacy-%'",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    let principal = Uuid::from_u128(0xA1);
    for group_by in ["none", "model", "principal", "upstream", "provider"] {
        for filters in [
            format!("&upstream_id={upstream_id}"),
            format!("&principal_id={principal}&providers=anthropic"),
            format!("&upstream_id={upstream_id}&principal_id={principal}&providers=anthropic"),
        ] {
            let uri = format!(
                "/admin/v1/dashboard/usage?range=1h&step=minute&group_by={group_by}{filters}"
            );
            let (full, totals) = usage_projection_pair(&admin_app, &uri).await;
            assert_usage_totals_match_full_collapse(&full, &totals);
            assert_eq!(totals["observed"], true);
            let series = totals["series"].as_array().unwrap();
            assert_eq!(
                series
                    .iter()
                    .map(|item| item["buckets"][0]["request_count"].as_u64().unwrap())
                    .sum::<u64>(),
                10,
                "{uri}"
            );
            if group_by == "model" {
                for (model, expected, priced, unpriced, unmetered) in [
                    ("priced", "priced", 1, 0, 0),
                    ("known-zero", "known_zero", 1, 0, 0),
                    ("unpriced", "unpriced", 0, 1, 0),
                    ("unmetered", "unmetered", 0, 0, 1),
                    ("mixed", "partial", 1, 1, 0),
                    ("legacy-unknown", "unknown", 0, 0, 0),
                    ("legacy-partial", "partial", 0, 0, 0),
                    ("legacy-zero", "unknown", 0, 0, 0),
                    ("legacy-cache-write", "unknown", 0, 0, 0),
                ] {
                    let bucket =
                        &series.iter().find(|item| item["key"] == model).unwrap()["buckets"][0];
                    assert_eq!(bucket["pricing_completeness"], expected, "{uri} {model}");
                    assert_eq!(bucket["priced_request_count"], priced, "{uri} {model}");
                    assert_eq!(bucket["unpriced_request_count"], unpriced, "{uri} {model}");
                    assert_eq!(
                        bucket["unmetered_request_count"], unmetered,
                        "{uri} {model}"
                    );
                }
            } else {
                let bucket = &series[0]["buckets"][0];
                assert_eq!(bucket["pricing_completeness"], "partial", "{uri}");
                assert_eq!(bucket["priced_request_count"], 3, "{uri}");
                assert_eq!(bucket["unpriced_request_count"], 2, "{uri}");
                assert_eq!(bucket["unmetered_request_count"], 1, "{uri}");
            }
            for bucket in full["series"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|item| item["buckets"].as_array().unwrap())
                .filter(|bucket| bucket["request_count"] == 0)
            {
                for field in [
                    "pricing_completeness",
                    "priced_request_count",
                    "unpriced_request_count",
                    "unmetered_request_count",
                ] {
                    assert!(bucket.get(field).is_none(), "{uri} {field}");
                }
            }
        }
    }
}

#[tokio::test]
async fn legacy_cache_write_zero_aggregate_does_not_hide_ttl_usage() {
    let clock = test_clock();
    let (_dir, storage) = temp_storage_with_clock(clock.clone()).await;
    let upstream_id = Uuid::from_u128(0x1280);
    for (index, (model, aggregate, ttl, principal)) in [
        ("same-rollup", Some(0), None, "principal-a"),
        ("same-rollup", None, Some(7), "principal-a"),
        ("separate-rollups", Some(0), None, "principal-a"),
        ("separate-rollups", None, Some(7), "principal-b"),
        ("mixed-native", Some(10), None, "principal-a"),
        ("mixed-native", None, Some(7), "principal-a"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = usage_event(
            TEST_NOW_UNIX_SECS - 60,
            &format!("legacy-cache-write-{index}"),
            upstream_id,
            "legacy-cache-write",
            0,
        );
        event.model = Some(model.to_owned());
        event.principal_id = Some(principal.to_owned());
        event.cost_usd_micros = None;
        event.cache_write_input_tokens = aggregate;
        event.cache_write_input_tokens_30m = ttl;
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    let rollups = storage
        .query_usage_rollups_in_range(
            UsageRollupResolution::Minute,
            TEST_NOW_UNIX_SECS - 120,
            TEST_NOW_UNIX_SECS,
        )
        .await
        .unwrap();
    let mixed = rollups
        .iter()
        .find(|row| row.model == "mixed-native")
        .unwrap();
    assert_eq!(mixed.cache_write_input_tokens, Some(10));
    assert_eq!(mixed.cache_write_input_tokens_30m, Some(7));
    assert_eq!(mixed.effective_cache_write_tokens(), 17);
    assert_eq!((mixed.request_count, mixed.unpriced_event_count), (2, 2));
    assert_eq!(
        derive_pricing_completeness(PricingCompletenessInput {
            request_count: mixed.request_count,
            priced_event_count: mixed.priced_event_count,
            unpriced_event_count: mixed.unpriced_event_count,
            unmetered_event_count: mixed.unmetered_event_count,
            virtual_cost_micros: mixed.virtual_cost_micros,
        }),
        Some(PricingCompleteness::Unpriced),
    );
    sqlx::query(
        "UPDATE usage_rollups_v2 SET priced_event_count = 0, \
         unpriced_event_count = 0, unmetered_event_count = 0",
    )
    .execute(storage.pool())
    .await
    .unwrap();
    let admin_app = app(test_state_with_clock(
        Config::default(),
        Some(storage),
        clock,
    ));
    for group_by in ["none", "model", "upstream"] {
        let uri = format!("/admin/v1/dashboard/usage?range=1h&step=minute&group_by={group_by}");
        let (full, totals) = usage_projection_pair(&admin_app, &uri).await;
        assert_usage_totals_match_full_collapse(&full, &totals);
        for response in [&full, &totals] {
            for bucket in response["series"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|series| series["buckets"].as_array().unwrap())
                .filter(|bucket| bucket["request_count"].as_u64().unwrap() > 0)
            {
                assert_eq!(bucket["pricing_completeness"], "unknown", "{uri}");
                assert_eq!(bucket["input_tokens"], 0);
                assert_eq!(bucket["output_tokens"], 0);
                assert_eq!(bucket["cache_creation_input_tokens"], 0);
                assert_eq!(bucket["cache_read_input_tokens"], 0);
                assert!(matches!(
                    bucket["cache_write_input_tokens"].as_u64(),
                    Some(0 | 10)
                ));
                assert!(bucket["cache_write_input_tokens_30m"].as_u64().unwrap() > 0);
                assert_eq!(bucket["virtual_cost_micros"], 0);
                assert_eq!(bucket["priced_request_count"], 0);
                assert_eq!(bucket["unpriced_request_count"], 0);
                assert_eq!(bucket["unmetered_request_count"], 0);
            }
        }
    }
    let (status, _, summary, _) = authed_json(
        admin_app,
        "GET",
        "/admin/v1/dashboard/summary?range=1h",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["totals"]["request_count"], 6);
    assert_eq!(summary["totals"]["pricing_completeness"], "unknown");
}

fn test_clock() -> ClockHandle {
    Arc::new(TestClock::new_at_secs(TEST_NOW_UNIX_SECS))
}

fn current_unix_secs(clock: &dyn cc_lb_clock::Clock) -> u64 {
    cc_lb_clock::unix_secs(clock.now())
}

async fn usage_projection_pair(admin_app: &axum::Router, full_uri: &str) -> (Value, Value) {
    let (full_status, _, full, _) = authed_json(admin_app.clone(), "GET", full_uri, None).await;
    let totals_uri = format!("{full_uri}&projection=totals");
    let (totals_status, _, totals, _) =
        authed_json(admin_app.clone(), "GET", totals_uri.as_str(), None).await;
    assert_eq!(full_status, StatusCode::OK);
    assert_eq!(totals_status, StatusCode::OK);
    (full, totals)
}

fn assert_usage_totals_match_full_collapse(full: &Value, totals: &Value) {
    for field in [
        "range",
        "step",
        "group_by",
        "window_start_unix_secs",
        "window_end_unix_secs",
        "truncated_series_count",
        "observed",
    ] {
        assert_eq!(full.get(field), totals.get(field), "response field {field}");
    }

    let full_series = full["series"].as_array().expect("full series array");
    let totals_series = totals["series"].as_array().expect("totals series array");
    assert_eq!(full_series.len(), totals_series.len());
    for (full_item, totals_item) in full_series.iter().zip(totals_series) {
        assert_eq!(full_item.get("key"), totals_item.get("key"));
        assert_eq!(
            full_item.get("upstream_name"),
            totals_item.get("upstream_name")
        );

        let full_buckets = full_item["buckets"].as_array().expect("full buckets array");
        let totals_buckets = totals_item["buckets"]
            .as_array()
            .expect("totals buckets array");
        assert_eq!(totals_buckets.len(), 1);
        let totals_bucket = &totals_buckets[0];
        assert_eq!(
            totals_bucket["bucket_start_unix_secs"],
            totals["window_start_unix_secs"]
        );

        for field in [
            "request_count",
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "error_count",
            "virtual_cost_micros",
            "latency_ms_sum",
            "latency_count",
            "proxy_setup_ms_sum",
            "proxy_setup_ms_count",
            "shape_ms_sum",
            "shape_ms_count",
            "sign_ms_sum",
            "sign_ms_count",
            "upstream_ttfb_ms_sum",
            "upstream_ttfb_ms_count",
            "upstream_body_ms_sum",
            "upstream_body_ms_count",
            "cost_input_micros",
            "cost_output_micros",
            "cost_cache_creation_5m_micros",
            "cost_cache_creation_1h_micros",
            "cost_cache_read_micros",
            "cache_write_input_tokens",
            "cache_write_input_tokens_30m",
            "cache_write_input_tokens_12h",
            "priced_request_count",
            "unpriced_request_count",
            "unmetered_request_count",
        ] {
            let expected = full_buckets
                .iter()
                .filter_map(|bucket| bucket.get(field).and_then(Value::as_u64))
                .sum::<u64>();
            let expected = full_buckets
                .iter()
                .any(|bucket| bucket.get(field).is_some())
                .then_some(expected);
            assert_eq!(
                totals_bucket.get(field).and_then(Value::as_u64),
                expected,
                "collapsed field {field} for {}",
                full_item["key"]
            );
        }

        let sum = |field: &str| {
            full_buckets
                .iter()
                .filter_map(|bucket| bucket[field].as_u64())
                .sum::<u64>()
        };
        let expected_completeness = derive_pricing_completeness(PricingCompletenessInput {
            request_count: sum("request_count"),
            priced_event_count: sum("priced_request_count"),
            unpriced_event_count: sum("unpriced_request_count"),
            unmetered_event_count: sum("unmetered_request_count"),
            virtual_cost_micros: sum("virtual_cost_micros"),
        })
        .map(|value| serde_json::to_value(value).unwrap());
        assert_eq!(
            totals_bucket.get("pricing_completeness"),
            expected_completeness.as_ref(),
            "collapsed pricing completeness for {}",
            full_item["key"]
        );

        let expected_latency_min = full_buckets
            .iter()
            .filter_map(|bucket| bucket["latency_ms_min"].as_u64())
            .min();
        let expected_latency_max = full_buckets
            .iter()
            .filter_map(|bucket| bucket["latency_ms_max"].as_u64())
            .max();
        assert_eq!(
            totals_bucket["latency_ms_min"].as_u64(),
            expected_latency_min
        );
        assert_eq!(
            totals_bucket["latency_ms_max"].as_u64(),
            expected_latency_max
        );
    }
}

fn assert_usage_bucket_fields(bucket: &Value, expected: &[(&str, u64)]) {
    for (field, expected) in expected {
        assert_eq!(
            bucket.get(field).and_then(Value::as_u64),
            Some(*expected),
            "usage bucket field {field}"
        );
    }
}

fn usage_event(
    ts: u64,
    request_id: &str,
    upstream_id: Uuid,
    upstream_name: &str,
    input_tokens: u64,
) -> RequestEvent {
    RequestEvent {
        ts_ms: Some(ts * 1000),
        event_id: Some(format!("event-{request_id}")),
        request_id: request_id.to_owned(),
        principal_id: Some(Uuid::from_u128(0xA1).to_string()),
        key_id: Some("test-key".to_owned()),
        upstream_id: Some(upstream_id),
        upstream_name: Some(upstream_name.to_owned()),
        model: Some("claude-sonnet-4-5".to_owned()),
        status: 200,
        input_tokens: Some(input_tokens),
        output_tokens: Some(0),
        cache_creation_input_tokens: Some(0),
        cache_read_input_tokens: Some(0),
        cost_usd_micros: Some(0),
        duration_ms: 10,
        request_body_first_chunk_ms: None,
        request_body_receive_ms: None,
        request_body_wait_ms: None,
        request_body_process_ms: None,
        request_body_chunk_count: None,
        response_body_wait_ms: None,
        response_body_process_ms: None,
        response_body_downstream_poll_gap_ms: None,
        retry_overhead_ms: None,
        ..Default::default()
    }
}

async fn assert_scoped_rollup_bounds(storage: &dyn Storage) {
    let start = TEST_NOW_UNIX_SECS / 60 * 60 - 600;
    let end = start + 120;
    let target = Uuid::from_u128(0x101);
    let other = Uuid::from_u128(0x102);
    let principal_a = Uuid::from_u128(0x201).to_string();
    let principal_b = Uuid::from_u128(0x202).to_string();
    for (id, timestamp, upstream, principal, tokens) in [
        ("before-start", start - 60, target, &principal_a, 1),
        ("at-start", start, target, &principal_a, 2),
        ("in-scope", start + 60, target, &principal_a, 3),
        ("at-end", end, target, &principal_a, 4),
        ("other-upstream", start, other, &principal_a, 5),
        ("other-principal", start, target, &principal_b, 6),
    ] {
        let mut event = usage_event(timestamp, id, upstream, "scope", tokens);
        event.principal_id = Some(principal.clone());
        storage.append_request_event(&event).await.unwrap();
    }
    storage.rollup_usage_once().await.unwrap();
    for (upstreams, principal, expected_tokens) in [
        (None, None, 16),
        (Some(&[target][..]), Some(principal_a.as_str()), 5),
        (
            Some(&[target, other, target][..]),
            Some(principal_a.as_str()),
            10,
        ),
        (Some(&[other][..]), Some(principal_b.as_str()), 0),
        (Some(&[][..]), None, 0),
    ] {
        let scoped = storage
            .query_usage_rollups_filtered(
                UsageRollupResolution::Minute,
                start,
                end,
                upstreams,
                principal,
            )
            .await
            .unwrap();
        assert_eq!(
            scoped.iter().map(|row| row.input_tokens).sum::<u64>(),
            expected_tokens,
        );
        assert!(scoped.iter().all(|row| {
            row.bucket_start >= start
                && row.bucket_start < end
                && upstreams.is_none_or(|ids| ids.contains(&row.upstream_id))
                && principal.is_none_or(|id| row.principal == id)
        }));
    }
}

#[tokio::test]
async fn dashboard_scoped_usage_rollups_sqlite() {
    let (_dir, storage) = temp_storage_with_clock(test_clock()).await;
    assert_scoped_rollup_bounds(storage.as_ref()).await;
}

#[tokio::test]
async fn dashboard_scoped_usage_rollups_postgres() {
    use cc_lb_storage_api::MetaStore;
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .expect("create dashboard test database");
    let storage = cc_lb_storage_postgres::PostgresStorage::new(
        isolated.pool(4).await.expect("postgres pool"),
        test_clock(),
    );
    storage.initialize().await.expect("dashboard migrations");
    assert_scoped_rollup_bounds(&storage).await;
}

#[tokio::test]
async fn dashboard_principal_totals_postgres_matches_raw_projection() {
    use cc_lb_storage_api::{MetaStore, PrincipalUsageScope, UsageRollupGrouping};

    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .expect("create dashboard test database");
    let clock = test_clock();
    let storage = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
        isolated.pool(4).await.expect("postgres pool"),
        clock.clone(),
    ));
    storage.initialize().await.expect("dashboard migrations");
    crate::admin_test_common::seed_default_admin_policy(storage.as_ref(), TEST_NOW_UNIX_SECS).await;
    let (a, b, c) = (
        Uuid::from_u128(0x101),
        Uuid::from_u128(0x102),
        Uuid::from_u128(0x103),
    );
    let start = TEST_NOW_UNIX_SECS / 3600 * 3600;
    let end = start + 3600;
    sqlx::query(
        "INSERT INTO upstream_spec_v1
         (id,name,kind,enabled,warmup_enabled,spec_revision,created_at,updated_at)
         VALUES ($1,'gemini-a','gemini_oauth',TRUE,FALSE,1,NOW(),NOW()),
                ($2,'gemini-b','gemini_oauth',TRUE,FALSE,1,NOW(),NOW()),
                ($3,'openai','openai_oauth',TRUE,FALSE,1,NOW(),NOW())",
    )
    .bind(a)
    .bind(b)
    .bind(c)
    .execute(storage.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO usage_rollups_v2
         (resolution,bucket_start_unix_secs,principal_id,upstream_id,upstream_name,model,
          request_count,input_tokens,cache_write_input_tokens,cache_write_input_tokens_30m,
          latency_count,latency_ms_sum,latency_ms_min,latency_ms_max,
          virtual_cost_micros,cost_input_micros,cost_components_event_count,
          priced_event_count,unpriced_event_count,updated_at)
         VALUES ('hour',$1,'Case',$3,'gemini-a','models_gemini',1,3,NULL,0,1,20,20,20,10,7,1,1,0,NOW()),
                ('hour',$1,'Case',$4,'gemini-b','gemini',1,7,0,NULL,1,50,50,50,0,100,0,0,1,NOW()),
                ('hour',$1,'case',$3,'gemini-a','gemini',1,8,NULL,NULL,0,0,NULL,NULL,0,0,1,1,0,NOW()),
                ('hour',$1,'case',$4,'gemini-b','gemini',1,2,NULL,NULL,0,0,NULL,NULL,0,0,0,1,0,NOW()),
                ('hour',$1,'éclair',$5,'openai','old',0,1,NULL,NULL,0,0,NULL,NULL,3,4,1,0,0,NOW()),
                ('hour',$2,'Case',$3,'gemini-a','gemini',99,99,NULL,NULL,0,0,NULL,NULL,0,0,0,0,0,NOW())",
    )
    .bind(start as i64)
    .bind(end as i64)
    .bind(a)
    .bind(b)
    .bind(c)
    .execute(storage.pool())
    .await
    .unwrap();

    let compact = storage
        .query_principal_usage_totals(
            UsageRollupResolution::Hour,
            (start, end),
            PrincipalUsageScope::Partitioned(&[(a, 0), (b, 0), (c, 1)]),
            None,
        )
        .await
        .unwrap()
        .expect("PostgreSQL must return one total per principal and partition");
    assert_eq!(compact.len(), 3);

    let pg_app = |storage: Arc<cc_lb_storage_postgres::PostgresStorage>| {
        let mut state = test_state_with_clock(Config::default(), None, clock.clone());
        state.storage = Some(storage);
        app(state)
    };
    let admin_app = pg_app(storage.clone());
    let base = "/admin/v1/dashboard/usage?range=1h&step=hour&group_by=principal";
    for suffix in [
        "",
        "&providers=gemini",
        "&providers=xai",
        "&principal_id=missing",
    ] {
        let raw = format!("{base}{suffix}&projection=full");
        let total = format!("{base}{suffix}&projection=totals");
        let (raw_status, _, raw, _) = authed_json(admin_app.clone(), "GET", &raw, None).await;
        let (status, headers, total, _) = authed_json(admin_app.clone(), "GET", &total, None).await;
        assert_eq!(
            (raw_status, status),
            (StatusCode::OK, StatusCode::OK),
            "{suffix}: raw={raw}, totals={total}"
        );
        assert!(!headers.contains_key(header::ETAG));
        assert_eq!(total, raw, "{suffix}");
        if suffix.is_empty() {
            assert_eq!(total["window_start_unix_secs"], start);
            assert_eq!(total["window_end_unix_secs"], end);
            let series = total["series"].as_array().unwrap();
            assert_eq!(series.len(), 3);
            assert_eq!(series[0]["key"], "Case");
            assert_eq!(series[1]["key"], "case");
            assert_eq!(series[2]["key"], "éclair");
            let mixed = &series[0]["buckets"][0];
            assert_eq!(mixed["request_count"], 2);
            assert_eq!(mixed["pricing_completeness"], "partial");
            assert_eq!(mixed["cost_input_micros"], 7);
            assert_eq!(mixed["cache_write_input_tokens"], 0);
            assert_eq!(mixed["cache_write_input_tokens_30m"], 0);
            let zero_cost = &series[1]["buckets"][0];
            assert_eq!(zero_cost["pricing_completeness"], "known_zero");
            assert_eq!(zero_cost["cost_input_micros"], 0);
            assert!(zero_cost.get("cache_write_input_tokens").is_none());
            let zero_requests = &series[2]["buckets"][0];
            assert_eq!(zero_requests["request_count"], 0);
            assert!(zero_requests.get("pricing_completeness").is_none());
            assert!(zero_requests.get("cost_input_micros").is_none());
        }
    }
    let collapsed = |grouping| {
        storage.query_collapsed_usage_rollups(
            UsageRollupResolution::Hour,
            (start, end),
            None,
            None,
            grouping,
        )
    };
    let buckets = collapsed(UsageRollupGrouping::Bucket)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buckets.len(), 1);
    assert_eq!(buckets[0].bucket_start, start);
    let upstreams = collapsed(UsageRollupGrouping::Upstream)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(upstreams.len(), 3);
    // Raw rows back the full projection, so it is the reference for both groupings.
    for group in ["upstream", "provider"] {
        for suffix in [
            "",
            "&providers=gemini",
            "&providers=xai",
            "&principal_id=Case",
            "&principal_id=missing",
        ] {
            let base =
                format!("/admin/v1/dashboard/usage?range=1h&step=hour&group_by={group}{suffix}");
            let (raw_status, _, raw, _) = authed_json(
                admin_app.clone(),
                "GET",
                &format!("{base}&projection=full"),
                None,
            )
            .await;
            let (status, _, total, _) = authed_json(
                admin_app.clone(),
                "GET",
                &format!("{base}&projection=totals"),
                None,
            )
            .await;
            assert_eq!((raw_status, status), (StatusCode::OK, StatusCode::OK));
            assert_eq!(total, raw, "{group}{suffix}");
        }
    }
    let (status, _, summary, _) = authed_json(
        admin_app.clone(),
        "GET",
        "/admin/v1/dashboard/summary?range=24h",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["totals"]["request_count"], 4);
    assert_eq!(summary["totals"]["input_tokens"], 21);
    assert_eq!(summary["totals"]["virtual_cost_micros"], 13);
    assert_eq!(summary["totals"]["avg_latency_ms"], 35.0);
    let last = summary["sparkline"]["buckets"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    assert_eq!(last["bucket_start_unix_secs"], start);
    assert_eq!(last["latency_ms_min"], 20);
    assert_eq!(last["latency_ms_max"], 50);
    assert_eq!(last["pricing_completeness"], "partial");

    // Use a fresh owner so provider cache entries from the single-family reads cannot
    // satisfy the union request.
    let union_storage = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
        storage.pool().clone(),
        test_clock(),
    ));
    let union_app = pg_app(union_storage);
    let union = format!("{base}&projection=totals&by_provider=true&providers=xai,gemini,openai");
    for filter in [String::new(), format!("&upstream_id={b}")] {
        let (status, _, data, _) =
            authed_json(union_app.clone(), "GET", &format!("{union}{filter}"), None).await;
        assert_eq!(status, StatusCode::OK, "{filter}: {data}");
        for family in ["gemini", "openai", "xai"] {
            let raw = format!("{base}&projection=full&providers={family}{filter}");
            let (status, _, raw, _) = authed_json(admin_app.clone(), "GET", &raw, None).await;
            assert_eq!(status, StatusCode::OK, "{family}{filter}: {raw}");
            assert_eq!(data["providers"][family]["data"], raw, "{family}{filter}");
        }
    }

    sqlx::query(
        "INSERT INTO usage_rollups_v2
         (resolution,bucket_start_unix_secs,principal_id,upstream_id,upstream_name,model,
          request_count,input_tokens,priced_event_count,updated_at)
         SELECT 'hour',$1,'wide',$2,'gemini-a','wide-' || i,
                1,CASE WHEN i<3 THEN 9223372036854775807 ELSE 0 END,9223372036854775807,NOW()
         FROM generate_series(1,3) AS i",
    )
    .bind(end as i64)
    .bind(a)
    .execute(storage.pool())
    .await
    .unwrap();
    let read_wide = || {
        storage.query_principal_usage_totals(
            UsageRollupResolution::Hour,
            (end, end + 3600),
            PrincipalUsageScope::All,
            Some("wide"),
        )
    };
    let wide = read_wide().await.unwrap().unwrap();
    assert_eq!(wide[0].input_tokens, u64::MAX - 1);
    assert_eq!(wide[0].pricing.priced_event_count, u64::MAX);
    sqlx::query("UPDATE usage_rollups_v2 SET request_count = 0 WHERE principal_id = 'wide' AND model = 'wide-3'")
        .execute(storage.pool())
        .await
        .unwrap();
    assert!(
        read_wide().await.unwrap().is_none(),
        "anomalous classification uses the raw fold"
    );

    sqlx::query("UPDATE usage_rollups_v2 SET effective_cache_write_input_tokens = -1 WHERE upstream_id = $1")
        .bind(c)
        .execute(storage.pool())
        .await
        .unwrap();
    let fresh = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
        storage.pool().clone(),
        test_clock(),
    ));
    let (status, _, data, _) = authed_json(pg_app(fresh), "GET", &union, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["providers"]["openai"]["status"], 500);
    assert_eq!(data["providers"]["gemini"]["data"]["observed"], true);
    assert_eq!(data["providers"]["xai"]["data"]["observed"], false);
}

#[tokio::test]
async fn dashboard_usage_suite_part_1() {
    usage_returns_200_grouped_by_model().await;
    usage_principal_filter_precedes_every_grouping_and_intersects_provider_scope().await;
    usage_etag_isolated_by_principal_filter().await;
    dashboard_etags_short_circuit_rollup_scans_before_response_building().await;
    usage_returns_200_grouped_by_principal().await;
    usage_totals_projection_preserves_full_series_totals().await;
    usage_totals_projection_preserves_components_across_rollup_lag().await;
    usage_totals_projection_preserves_recorded_zero_components_across_rollups().await;
    usage_totals_projection_matches_upstream_filter_and_empty_transition().await;
    usage_rejects_invalid_projection().await;
}

#[tokio::test]
async fn dashboard_usage_suite_part_2() {
    usage_rejects_invalid_group_by().await;
    usage_filters_by_upstream_id().await;
    usage_principal_enriches_mixed_legacy_and_component_costs().await;
    usage_principal_preserves_recorded_zero_component_costs().await;
    usage_principal_preserves_components_when_request_events_are_ahead().await;
    usage_principal_totals_returns_all_principals_with_component_costs_beyond_top_5_and_20().await;
    usage_non_principal_grouping_does_not_expose_component_costs().await;
    summary_error_rate_excludes_client_navigation_statuses().await;
    usage_503_when_storage_missing().await;
    usage_is_unchanged_when_diagnostics_are_taken_before_storage().await;
}

#[tokio::test]
async fn dashboard_usage_suite_part_3() {
    summary_anthropic_without_excluded_statuses_is_unchanged().await;
    summary_counts_failed_websocket_sessions_as_errors().await;
    summary_captured_provider_scope_matches_global_error_oracle().await;
}
