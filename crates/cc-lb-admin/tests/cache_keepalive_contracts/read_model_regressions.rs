use std::{
    collections::{BTreeMap, HashMap},
    process::Command,
};

use axum::http::StatusCode;
use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, Pricing, UsdPerMillion};
use cc_lb_storage_api::{
    CacheKeepaliveEvidenceRow, CacheKeepaliveSessionStore, CacheKeepaliveTerminalReason,
    CacheKeepaliveTurnRow, CacheTtl, RequestEvent, RequestEventProjections, RequestEventStore,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::config_admin_common::{app, authed_json};

use super::fixtures::{cache_keepalive_decision, cache_keepalive_replace_request};
use super::{create_principal_id as create_fixed_principal_id, keepalive_detail_uri};

const UPSTREAM_ID: Uuid = Uuid::from_u128(0xa11ce);
const MODEL: &str = "claude-sonnet-4-5";
const CYCLE_ONE: Uuid = Uuid::from_u128(1);
const CYCLE_TWO: Uuid = Uuid::from_u128(2);
const CHILD_ENV: &str = "CC_LB_ADMIN_READ_MODEL_REGRESSION";

// Summary SQL observes database wall time; keep the HTTP clock and persisted
// fixture timeline on the same live epoch without changing relative scenarios.
fn now_unix_secs() -> u64 {
    static NOW: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("wall clock")
            .as_secs()
    });
    *NOW
}

async fn create_principal_id() -> (
    tempfile::TempDir,
    std::sync::Arc<cc_lb_storage_sqlite::SqliteStorage>,
    cc_lb_admin::AdminState,
    String,
) {
    let (directory, storage, mut state, principal) = create_fixed_principal_id().await;
    state.clock = std::sync::Arc::new(cc_lb_clock::TestClock::new_at_secs(now_unix_secs()));
    (directory, storage, state, principal)
}

fn install_regression_catalog() {
    let mut models = HashMap::new();
    models.insert(
        MODEL.to_owned(),
        Pricing {
            native: None,
            model: MODEL.to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(3),
            output_per_million_usd: UsdPerMillion::from_whole_usd(15),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: BTreeMap::new(),
        },
    );
    let mut cache_creation_per_million_usd = HashMap::new();
    cache_creation_per_million_usd
        .insert(MODEL.to_owned(), UsdPerMillion::from_micros_usd(3_750_000));
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(MODEL.to_owned(), UsdPerMillion::from_micros_usd(300_000));
    cc_lb_pricing::global_catalog().install_snapshot(CatalogSnapshot {
        payload_hash: "cache-keepalive-read-model-regressions".to_owned(),
        fetched_at_ms: 1,
        models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd,
        cache_read_per_million_usd,
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates: HashMap::new(),
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    });
}

async fn get_json(state: &cc_lb_admin::AdminState, uri: &str) -> (StatusCode, Value) {
    let (status, _headers, body, _raw) = authed_json(app(state.clone()), "GET", uri, None).await;
    (status, body)
}

/// Compare JSON dollar amounts at the persisted microdollar precision.
///
/// JSON numbers are parsed as binary floating point, so values such as
/// `-0.021` can differ by a few representational bits at the HTTP boundary.
fn assert_json_dollars(value: &Value, expected_micros: i64) {
    let actual_dollars = value.as_f64().expect("JSON dollar amount");
    let actual_micros = (actual_dollars * 1_000_000.0).round() as i64;
    assert_eq!(
        actual_micros, expected_micros,
        "expected {expected_micros} microdollars, got {actual_dollars} dollars ({actual_micros} microdollars)"
    );
}

async fn seed_session(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    principal_id: &str,
    session_key_hash: &str,
    cycle_id: Uuid,
    terminal: bool,
) {
    let mut request = cache_keepalive_replace_request(
        principal_id,
        session_key_hash,
        now_unix_secs(),
        now_unix_secs() + 300,
    );
    request.cycle_id = cycle_id;
    storage
        .replace_from_real_request_fenced(&request, None)
        .await
        .expect("seed cache keepalive regression session");
    if terminal {
        assert!(
            storage
                .mark_cache_keepalive_terminal(
                    session_key_hash,
                    1,
                    CacheKeepaliveTerminalReason::MaxRefreshes,
                    None,
                    now_unix_secs() + 1,
                )
                .await
                .expect("terminalize cache keepalive regression session")
        );
    }
}

struct AppendTurnParams<'a> {
    principal_id: &'a str,
    session_key_hash: &'a str,
    cycle_id: Uuid,
    source_ref_id: &'a str,
    ts: u64,
    cache_read_input_tokens: u64,
    cost_micros: i64,
    hit_miss: &'a str,
    with_follow_up: bool,
}

async fn append_turn(storage: &cc_lb_storage_sqlite::SqliteStorage, params: AppendTurnParams<'_>) {
    let AppendTurnParams {
        principal_id,
        session_key_hash,
        cycle_id,
        source_ref_id,
        ts,
        cache_read_input_tokens,
        cost_micros,
        hit_miss,
        with_follow_up,
    } = params;
    let event_id = format!("event-{source_ref_id}");
    let mut decision =
        cache_keepalive_decision(principal_id, source_ref_id, ts.saturating_mul(1_000));
    decision.session_key_hash = Some(session_key_hash.to_owned());
    decision.upstream_id = UPSTREAM_ID;
    decision.decision = "reschedule".to_owned();
    decision.reason = "cache_keepalive_turn".to_owned();
    decision.generation = 1;
    decision.ttl = CacheTtl::Ttl5m;

    let turn = CacheKeepaliveTurnRow {
        source_ref_id: source_ref_id.to_owned(),
        session_key_hash: session_key_hash.to_owned(),
        principal_id: principal_id.to_owned(),
        accounting_key_id: None,
        upstream_id: UPSTREAM_ID,
        cycle_id: Some(cycle_id),
        model: MODEL.to_owned(),
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: 0,
        cache_creation_input_tokens_5m: 0,
        cache_creation_input_tokens_1h: 0,
        cache_read_input_tokens,
        cost_micros: Some(cost_micros),
        hit_miss: hit_miss.to_owned(),
        ts,
    };
    let mut evidence = vec![CacheKeepaliveEvidenceRow {
        evidence_id: format!("renewal-{source_ref_id}"),
        cycle_id: Some(cycle_id),
        evidence_kind: "renewal".to_owned(),
        request_start_ms: ts.saturating_mul(1_000),
        prefix_fingerprint: Some("fingerprint".to_owned()),
        prefix_hash: Some("prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: principal_id.to_owned(),
        upstream_id: UPSTREAM_ID,
        model: MODEL.to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some(hit_miss.to_owned()),
        cache_read_input_tokens: Some(cache_read_input_tokens),
        gross_prompt_tokens: None,
        cost_micros: Some(cost_micros),
        request_ref: Some(format!("request-{source_ref_id}")),
        event_ref: Some(source_ref_id.to_owned()),
        session_key_hash: None,
        cycle_anchor_ms: Some(ts.saturating_sub(270).saturating_mul(1_000)),
    }];
    if with_follow_up {
        evidence.push(CacheKeepaliveEvidenceRow {
            evidence_id: format!("follow-up-{source_ref_id}"),
            cycle_id: Some(cycle_id),
            evidence_kind: "follow_up".to_owned(),
            request_start_ms: ts.saturating_mul(1_000).saturating_add(31_000),
            prefix_fingerprint: Some("fingerprint".to_owned()),
            prefix_hash: Some("prefix".to_owned()),
            prefix_policy_version: Some("policy".to_owned()),
            prefix_schema_version: Some("schema".to_owned()),
            principal_id: principal_id.to_owned(),
            upstream_id: UPSTREAM_ID,
            model: MODEL.to_owned(),
            ttl: CacheTtl::Ttl5m,
            hit_miss: Some("hit".to_owned()),
            cache_read_input_tokens: Some(cache_read_input_tokens),
            gross_prompt_tokens: None,
            cost_micros: None,
            request_ref: Some(format!("follow-up-request-{source_ref_id}")),
            event_ref: None,
            session_key_hash: None,
            cycle_anchor_ms: None,
        });
    }
    storage
        .append_request_event_with_projections(
            &RequestEvent {
                ts,
                ts_ms: Some(ts.saturating_mul(1_000)),
                request_id: format!("request-{source_ref_id}"),
                source_kind: Some("renewal".to_owned()),
                source_ref_id: Some(source_ref_id.to_owned()),
                event_id: Some(event_id),
                principal_id: Some(principal_id.to_owned()),
                upstream_id: Some(UPSTREAM_ID),
                model: Some(MODEL.to_owned()),
                status: 200,
                duration_ms: 1,
                ..RequestEvent::default()
            },
            &RequestEventProjections {
                turn: Some(turn),
                decision,
                evidence,
            },
        )
        .await
        .expect("append cache keepalive regression turn");
}

fn run_isolated(test_name: &str) {
    let output =
        Command::new(std::env::current_exe().expect("current integration test executable"))
            .args(["--exact", test_name, "--nocapture"])
            .env(CHILD_ENV, test_name)
            .output()
            .expect("run isolated cache keepalive regression");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains(test_name) && stdout.contains("1 passed"),
        "isolated regression did not execute successfully\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn unowned_legacy_turn_http_preserves_owned_pending_cycle() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::unowned_legacy_turn_http_preserves_owned_pending_cycle";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("isolated runtime")
            .block_on(unowned_legacy_turn_http_preserves_owned_pending_cycle_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn unowned_legacy_turn_http_preserves_owned_pending_cycle_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal) = create_principal_id().await;
    let id = "owned-with-unowned-history";
    seed_session(&storage, &principal, id, CYCLE_ONE, false).await;
    for (source_ref_id, ts, cost_micros) in [
        ("owned-legacy", now_unix_secs(), 6_000),
        ("unowned-latest", now_unix_secs() + 1, 1_000),
    ] {
        append_turn(
            &storage,
            AppendTurnParams {
                principal_id: &principal,
                session_key_hash: id,
                cycle_id: CYCLE_ONE,
                source_ref_id,
                ts,
                cache_read_input_tokens: 20_000,
                cost_micros,
                hit_miss: "hit",
                with_follow_up: false,
            },
        )
        .await;
        sqlx::query("UPDATE cache_keepalive_turns SET cycle_id = NULL WHERE source_ref_id = ?")
            .bind(source_ref_id)
            .execute(storage.pool())
            .await
            .expect("legacy null-cycle turn");
    }
    // Only the owned legacy turn retains renewal evidence carrying CYCLE_ONE.
    delete_turn_evidence(&storage, "unowned-latest").await;
    let (status, detail) = get_json(&state, &keepalive_detail_uri(&principal, id)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["total_renewals_current_cycle"], 1, "{detail}");
    assert_eq!(detail["retained_renewals"], 2);
    assert_eq!(detail["turns"].as_array().unwrap().len(), 2);
    assert_eq!(detail["turns"][0]["pending"], false);
    assert_eq!(detail["turns"][1]["pending"], true);
    assert_eq!(detail["turns"][1]["cycle_id"], CYCLE_ONE.to_string());
    assert_eq!(detail["is_last_pending"], true);
    assert_eq!(detail["evidence_status"], "unknown");
    assert_json_dollars(&detail["total_spent"], 7_000);
    let gaps = detail["gaps"].as_array().unwrap();
    assert!(
        gaps.iter()
            .any(|gap| gap["cycle_id"].is_null() && gap["ending_kind"] == "followup_unknown")
    );
    assert!(
        gaps.iter()
            .any(|gap| gap["cycle_id"] == CYCLE_ONE.to_string()
                && gap["ending_kind"] == "scheduled_waiting")
    );
}

#[test]
fn terminal_unfollowed_hit_and_miss_preserve_observed_loss() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::terminal_unfollowed_hit_and_miss_preserve_observed_loss";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(terminal_unfollowed_hit_and_miss_preserve_observed_loss_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn terminal_unfollowed_hit_and_miss_preserve_observed_loss_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(
        &storage,
        &principal_id,
        "terminal-hit-miss",
        CYCLE_ONE,
        true,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "terminal-hit-miss",
            cycle_id: CYCLE_ONE,
            source_ref_id: "terminal-hit",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "terminal-hit-miss",
            cycle_id: CYCLE_ONE,
            source_ref_id: "terminal-miss",
            ts: now_unix_secs() + 1,
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: false,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "terminal list: {body:?}");
    assert_eq!(body["summary"]["total_spent"], json!(0.021));
    assert_eq!(body["summary"]["total_avoided"], json!(0.0));
    assert_json_dollars(&body["summary"]["cost_saved"], -21_000);
    assert_eq!(body["summary"]["evidence_status"], "observed");
    assert_eq!(body["summary"]["retained_successful_hits"], 1);

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "terminal-hit-miss"),
    )
    .await;
    assert_eq!(detail_status, StatusCode::OK, "terminal detail: {detail:?}");
    assert_eq!(detail["total_spent"], json!(0.021));
    assert_eq!(detail["total_avoided"], json!(0.0));
    assert_json_dollars(&detail["net_pnl"], -21_000);
    assert_eq!(detail["evidence_status"], "observed");
    let turns = detail["turns"].as_array().expect("terminal detail turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["followed_up"], false);
    assert_eq!(turns[1]["followed_up"], false);
}

#[test]
fn terminal_unfollowed_hit_only_preserves_observed_loss() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::terminal_unfollowed_hit_only_preserves_observed_loss";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(terminal_unfollowed_hit_only_preserves_observed_loss_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn terminal_unfollowed_hit_only_preserves_observed_loss_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(
        &storage,
        &principal_id,
        "terminal-hit-only",
        CYCLE_ONE,
        true,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "terminal-hit-only",
            cycle_id: CYCLE_ONE,
            source_ref_id: "terminal-hit-only",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "terminal hit-only list: {body:?}");
    assert_eq!(body["summary"]["total_spent"], json!(0.006));
    assert_eq!(body["summary"]["total_avoided"], json!(0.0));
    assert_json_dollars(&body["summary"]["cost_saved"], -6_000);
    assert_eq!(body["summary"]["evidence_status"], "observed");
    assert_eq!(body["summary"]["retained_successful_hits"], 1);

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "terminal-hit-only"),
    )
    .await;
    assert_eq!(
        detail_status,
        StatusCode::OK,
        "terminal hit-only detail: {detail:?}"
    );
    assert_eq!(detail["total_spent"], json!(0.006));
    assert_eq!(detail["total_avoided"], json!(0.0));
    assert_json_dollars(&detail["net_pnl"], -6_000);
    assert_eq!(detail["evidence_status"], "observed");
    let turns = detail["turns"].as_array().expect("terminal hit-only turns");
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0]["followed_up"], false);
    assert_eq!(turns[0]["pending"], false);
    assert_json_dollars(&turns[0]["pnl"], -6_000);
}

#[test]
fn replacement_retains_c1_economics_without_inheriting_c2_timeline() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::replacement_retains_c1_economics_without_inheriting_c2_timeline";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(replacement_retains_c1_economics_without_inheriting_c2_timeline_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn replacement_retains_c1_economics_without_inheriting_c2_timeline_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(&storage, &principal_id, "replaced-c1-c2", CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "replaced-c1-c2",
            cycle_id: CYCLE_ONE,
            source_ref_id: "c1-turn",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 21_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    let mut replacement = cache_keepalive_replace_request(
        &principal_id,
        "replaced-c1-c2",
        now_unix_secs() + 2,
        now_unix_secs() + 302,
    );
    replacement.cycle_id = CYCLE_TWO;
    storage
        .replace_from_real_request_fenced(&replacement, None)
        .await
        .expect("replace c1 with c2");

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "replacement list: {body:?}");
    assert_eq!(body["summary"]["total_spent"], json!(0.021));
    assert_eq!(body["summary"]["total_avoided"], json!(0.069));
    assert_eq!(body["summary"]["cost_saved"], json!(0.048));
    assert_eq!(body["summary"]["retained_successful_hits"], 1);
    assert_eq!(body["summary"]["evidence_status"], "observed");

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "replaced-c1-c2"),
    )
    .await;
    assert_eq!(
        detail_status,
        StatusCode::OK,
        "replacement detail: {detail:?}"
    );
    assert!(detail["is_active"].as_bool().expect("replacement active"));
    assert_eq!(detail["total_spent"], json!(0.021));
    assert_eq!(detail["total_avoided"], json!(0.069));
    assert_eq!(detail["net_pnl"], json!(0.048));
    assert_eq!(detail["total_renewals_current_cycle"], 0);
    assert_eq!(detail["is_last_pending"], false);
    assert_eq!(detail["turns"].as_array().unwrap().len(), 1);
    assert_eq!(detail["turns"][0]["cycle_id"], json!(CYCLE_ONE.to_string()));
    assert_eq!(detail["turns"][0]["pending"], false);
    assert_eq!(
        detail["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|gap| gap["pulses"].as_array().unwrap().len())
            .sum::<usize>(),
        1
    );
}

#[test]
fn persisted_zero_cost_is_real_zero_spend_in_http_pnl() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::persisted_zero_cost_is_real_zero_spend_in_http_pnl";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(persisted_zero_cost_is_real_zero_spend_in_http_pnl_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn persisted_zero_cost_is_real_zero_spend_in_http_pnl_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(
        &storage,
        &principal_id,
        "persisted-zero-cost",
        CYCLE_ONE,
        true,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "persisted-zero-cost",
            cycle_id: CYCLE_ONE,
            source_ref_id: "zero-cost-turn",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 0,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "zero-cost list: {body:?}");
    assert_eq!(body["summary"]["total_spent"], json!(0.0));
    assert_eq!(body["summary"]["total_avoided"], json!(0.069));
    assert_eq!(body["summary"]["cost_saved"], json!(0.069));

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "persisted-zero-cost"),
    )
    .await;
    assert_eq!(
        detail_status,
        StatusCode::OK,
        "zero-cost detail: {detail:?}"
    );
    assert_eq!(detail["total_spent"], json!(0.0));
    assert_eq!(detail["net_pnl"], json!(0.069));
    assert_eq!(detail["turns"][0]["pnl"], json!(0.069));
}

#[test]
fn miss_attempt_is_not_counted_as_successful_renewal() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::miss_attempt_is_not_counted_as_successful_renewal";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(miss_attempt_is_not_counted_as_successful_renewal_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn miss_attempt_is_not_counted_as_successful_renewal_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(
        &storage,
        &principal_id,
        "miss-only-session",
        CYCLE_ONE,
        true,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "miss-only-session",
            cycle_id: CYCLE_ONE,
            source_ref_id: "miss-only-turn",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: false,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "miss list: {body:?}");
    assert_eq!(body["summary"]["retained_successful_hits"], 0);
    assert_eq!(body["summary"]["total_spent"], json!(0.015));
    assert_eq!(body["summary"]["total_avoided"], json!(0.0));

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "miss-only-session"),
    )
    .await;
    assert_eq!(detail_status, StatusCode::OK, "miss detail: {detail:?}");
    assert_eq!(detail["total_renewals_current_cycle"], 0);
    assert_eq!(detail["turns"][0]["renewals"], 0);
    assert_eq!(detail["turns"][0]["followed_up"], false);
    assert_json_dollars(&detail["turns"][0]["pnl"], -15_000);
}

#[test]
fn paused_current_cycle_pending_http_contract() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::paused_current_cycle_pending_http_contract";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("isolated runtime")
            .block_on(paused_current_cycle_pending_http_contract_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn paused_current_cycle_pending_http_contract_case() {
    install_regression_catalog();
    let (_directory, storage, mut state, principal) = create_principal_id().await;
    let wall_now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    state.clock = std::sync::Arc::new(cc_lb_clock::TestClock::new_at_secs(wall_now));
    let id = "paused-paid-cycle";
    let mut request = cache_keepalive_replace_request(&principal, id, wall_now, wall_now + 300);
    request.cycle_id = CYCLE_ONE;
    storage
        .replace_from_real_request_fenced(&request, None)
        .await
        .expect("seed current cycle");
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal,
            session_key_hash: id,
            cycle_id: CYCLE_ONE,
            source_ref_id: "paused-paid",
            ts: wall_now - 2,
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    assert!(
        storage
            .begin_cache_keepalive_request_fenced(id, None, wall_now, wall_now + 60)
            .await
            .expect("pause current cycle")
    );
    let (status, detail) = get_json(&state, &keepalive_detail_uri(&principal, id)).await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["state"], "in_request");
    assert_eq!(detail["is_active"], false);
    assert_eq!(
        detail["gaps"][0]["ending_kind"], "followup_pending",
        "{detail}"
    );
    assert_eq!(
        detail["follow_up_outcomes"],
        json!({
            "observed": 0, "not_needed": 0, "pending": 1, "no_follow_up": 0, "unknown": 0
        })
    );
    assert_eq!(detail["is_last_pending"], true);
    assert_eq!(detail["turns"][0]["pending"], true);
    assert_eq!(detail["evidence_status"], "pending");
    assert_json_dollars(&detail["total_spent"], 6_000);
    let (status, list) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["summary"]["evidence_status"], "pending", "{list}");
    assert_eq!(list["summary"]["renewing_now"], 0);
    storage
        .append_request_event_with_evidence(
            &RequestEvent {
                ts: wall_now,
                ts_ms: Some(wall_now * 1_000),
                request_id: "paused-follow-up-request".to_owned(),
                event_id: Some("paused-follow-up-event".to_owned()),
                principal_id: Some(principal.clone()),
                ..RequestEvent::default()
            },
            &[CacheKeepaliveEvidenceRow {
                evidence_id: "paused-matching-followup".to_owned(),
                cycle_id: None,
                evidence_kind: "follow_up".to_owned(),
                request_start_ms: (wall_now - 1) * 1_000,
                prefix_fingerprint: Some("fingerprint".to_owned()),
                prefix_hash: Some("prefix".to_owned()),
                prefix_policy_version: Some("policy".to_owned()),
                prefix_schema_version: Some("schema".to_owned()),
                principal_id: principal.clone(),
                upstream_id: UPSTREAM_ID,
                model: MODEL.to_owned(),
                ttl: CacheTtl::Ttl5m,
                hit_miss: Some("hit".to_owned()),
                cache_read_input_tokens: Some(20_000),
                gross_prompt_tokens: None,
                cost_micros: None,
                request_ref: Some("paused-follow-up-request".to_owned()),
                event_ref: None,
                session_key_hash: None,
                cycle_anchor_ms: None,
            }],
        )
        .await
        .expect("record matching follow-up");
    let (_, observed) = get_json(&state, &keepalive_detail_uri(&principal, id)).await;
    assert_eq!(observed["gaps"][0]["ending_kind"], "followup_before_expiry");
    assert_eq!(observed["is_last_pending"], false);
    assert_eq!(observed["turns"][0]["pending"], false);
    assert_eq!(observed["evidence_status"], "observed");
    assert_eq!(observed["follow_up_outcomes"]["not_needed"], 1);
    assert_json_dollars(&observed["total_avoided"], 0);
    assert_eq!(
        observed["gaps"][0]["natural_expiry_ms"],
        (wall_now + 28) * 1_000
    );
    assert_eq!(observed["turns"][0]["followed_up"], false);
    assert_json_dollars(&observed["net_pnl"], -6_000);
    for query in ["?limit=10", "?summary_only=true"] {
        let (status, body) = get_json(
            &state,
            &format!("/admin/v1/principals/{principal}/cache-keepalive{query}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["summary"]["not_needed_cycles"], 1);
        assert_json_dollars(&body["summary"]["total_avoided"], 0);
        assert_json_dollars(&body["summary"]["total_spent"], 6_000);
        assert_json_dollars(&body["summary"]["cost_saved"], -6_000);
    }
}

#[test]
fn active_unfollowed_turns_are_pending_but_active_followup_is_observed() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::active_unfollowed_turns_are_pending_but_active_followup_is_observed";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(active_unfollowed_turns_are_pending_but_active_followup_is_observed_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn active_unfollowed_turns_are_pending_but_active_followup_is_observed_case() {
    install_regression_catalog();

    let (_pending_directory, pending_storage, pending_state, pending_principal_id) =
        create_principal_id().await;
    seed_session(
        &pending_storage,
        &pending_principal_id,
        "active-unfollowed-hit",
        CYCLE_ONE,
        false,
    )
    .await;
    append_turn(
        &pending_storage,
        AppendTurnParams {
            principal_id: &pending_principal_id,
            session_key_hash: "active-unfollowed-hit",
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-unfollowed-hit",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    seed_session(
        &pending_storage,
        &pending_principal_id,
        "active-unfollowed-miss",
        CYCLE_TWO,
        false,
    )
    .await;
    append_turn(
        &pending_storage,
        AppendTurnParams {
            principal_id: &pending_principal_id,
            session_key_hash: "active-unfollowed-miss",
            cycle_id: CYCLE_TWO,
            source_ref_id: "active-unfollowed-miss",
            ts: now_unix_secs() + 1,
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: false,
        },
    )
    .await;

    let (pending_status, pending_body) = get_json(
        &pending_state,
        &format!("/admin/v1/principals/{pending_principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        pending_status,
        StatusCode::OK,
        "active unfollowed list: {pending_body:?}"
    );
    assert_eq!(pending_body["summary"]["evidence_status"], "pending");
    assert_json_dollars(&pending_body["summary"]["cost_saved"], -21_000);
    assert_json_dollars(&pending_body["summary"]["total_avoided"], 0);

    let (_observed_directory, observed_storage, observed_state, observed_principal_id) =
        create_principal_id().await;
    seed_session(
        &observed_storage,
        &observed_principal_id,
        "active-followup",
        CYCLE_ONE,
        false,
    )
    .await;
    append_turn(
        &observed_storage,
        AppendTurnParams {
            principal_id: &observed_principal_id,
            session_key_hash: "active-followup",
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-followup",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    seed_session(
        &observed_storage,
        &observed_principal_id,
        "active-followup-miss",
        CYCLE_TWO,
        false,
    )
    .await;
    append_turn(
        &observed_storage,
        AppendTurnParams {
            principal_id: &observed_principal_id,
            session_key_hash: "active-followup-miss",
            cycle_id: CYCLE_TWO,
            source_ref_id: "active-followup-miss",
            ts: now_unix_secs() + 1,
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: true,
        },
    )
    .await;

    let (observed_status, observed_body) = get_json(
        &observed_state,
        &format!("/admin/v1/principals/{observed_principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        observed_status,
        StatusCode::OK,
        "active follow-up list: {observed_body:?}"
    );
    assert_eq!(observed_body["summary"]["evidence_status"], "observed");
    assert_json_dollars(&observed_body["summary"]["total_spent"], 21_000);
    // The first cycle's follow-up also matches the second cycle's prefix and
    // arrives exactly at that cycle's natural expiry. Its later follow-up must
    // not replace the earliest match or invent a second saving.
    assert_json_dollars(&observed_body["summary"]["total_avoided"], 69_000);
    assert_json_dollars(&observed_body["summary"]["cost_saved"], 48_000);
    assert_eq!(observed_body["summary"]["not_needed_cycles"], 1);
    assert_eq!(observed_body["summary"]["retained_successful_hits"], 1);
    let (miss_detail_status, miss_detail) = get_json(
        &observed_state,
        &keepalive_detail_uri(&observed_principal_id, "active-followup-miss"),
    )
    .await;
    assert_eq!(
        miss_detail_status,
        StatusCode::OK,
        "active miss follow-up detail: {miss_detail:?}"
    );
    assert_json_dollars(&miss_detail["total_spent"], 15_000);
    assert_json_dollars(&miss_detail["total_avoided"], 0);
    assert_json_dollars(&miss_detail["net_pnl"], -15_000);
    assert_eq!(miss_detail["turns"][0]["followed_up"], false);
    assert_eq!(
        miss_detail["gaps"][0]["ending_kind"],
        "followup_before_expiry"
    );
    assert_eq!(miss_detail["follow_up_outcomes"]["not_needed"], 1);
}

#[test]
fn active_same_cycle_hit_then_miss_shared_follow_up_credits_earliest_renewal() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::active_same_cycle_hit_then_miss_shared_follow_up_credits_earliest_renewal";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(
                active_same_cycle_hit_then_miss_shared_follow_up_credits_earliest_renewal_case(),
            );
        return;
    }
    run_isolated(TEST_NAME);
}

async fn active_same_cycle_hit_then_miss_shared_follow_up_credits_earliest_renewal_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    let session_key_hash = "active-same-cycle-hit-miss";
    seed_session(&storage, &principal_id, session_key_hash, CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash,
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-same-cycle-hit",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash,
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-same-cycle-miss",
            ts: now_unix_secs() + 1,
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: true,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "same-cycle hit then miss list: {body:?}"
    );
    assert_eq!(body["summary"]["evidence_status"], "observed");
    assert_json_dollars(&body["summary"]["total_spent"], 21_000);
    assert_json_dollars(&body["summary"]["total_avoided"], 69_000);
    assert_json_dollars(&body["summary"]["cost_saved"], 48_000);
    assert_eq!(body["summary"]["retained_successful_hits"], 1);

    let row = body["rows"]
        .as_array()
        .expect("same-cycle rows")
        .iter()
        .find(|row| row["id"] == session_key_hash)
        .expect("same-cycle session row");
    assert_eq!(row["evidence_status"], "observed");
    assert_json_dollars(&row["total_spent"], 21_000);
    assert_json_dollars(&row["total_avoided"], 69_000);
    assert_json_dollars(&row["net_pnl"], 48_000);

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, session_key_hash),
    )
    .await;
    assert_eq!(
        detail_status,
        StatusCode::OK,
        "same-cycle hit then miss detail: {detail:?}"
    );
    assert_eq!(detail["evidence_status"], "observed");
    assert_json_dollars(&detail["total_spent"], 21_000);
    assert_json_dollars(&detail["total_avoided"], 69_000);
    assert_json_dollars(&detail["net_pnl"], 48_000);
    assert_eq!(detail["is_last_pending"], false);
    let turns = detail["turns"].as_array().expect("same-cycle detail turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["turn_number"], 2);
    assert_eq!(
        turns[0]["label"],
        "saved cycle (savings credited to another renewal)"
    );
    assert_eq!(turns[0]["renewals"], 0);
    assert_eq!(turns[0]["pending"], false);
    assert_eq!(turns[0]["followed_up"], false);
    assert_json_dollars(&turns[0]["pnl"], -15_000);
    assert_eq!(turns[1]["turn_number"], 1);
    assert_eq!(turns[1]["label"], "cache used by follow-up");
    assert_eq!(turns[1]["renewals"], 1);
    assert_eq!(turns[1]["pending"], false);
    assert_eq!(turns[1]["followed_up"], true);
    assert_json_dollars(&turns[1]["pnl"], 63_000);
}

#[test]
fn active_two_follow_ups_select_earliest_follow_up_renewal() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::active_two_follow_ups_select_earliest_follow_up_renewal";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(active_two_follow_ups_select_earliest_follow_up_renewal_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn active_two_follow_ups_select_earliest_follow_up_renewal_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    let session_key_hash = "active-two-follow-ups";
    seed_session(&storage, &principal_id, session_key_hash, CYCLE_ONE, false).await;

    // F1 matches only the hit R1; F2 matches only the miss R2. The HTTP
    // read model must credit the earliest qualifying follow-up, not the miss.
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash,
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-two-follow-ups-r1",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash,
            cycle_id: CYCLE_ONE,
            source_ref_id: "active-two-follow-ups-r2",
            ts: now_unix_secs() + 1,
            cache_read_input_tokens: 20_000,
            cost_micros: 15_000,
            hit_miss: "miss",
            with_follow_up: true,
        },
    )
    .await;

    let (status, body) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "two-follow-up list: {body:?}");
    assert_eq!(body["summary"]["evidence_status"], "observed");
    assert_json_dollars(&body["summary"]["total_spent"], 21_000);
    assert_json_dollars(&body["summary"]["total_avoided"], 69_000);
    assert_json_dollars(&body["summary"]["cost_saved"], 48_000);
    assert_eq!(body["summary"]["retained_successful_hits"], 1);
    let row = body["rows"]
        .as_array()
        .expect("two-follow-up rows")
        .iter()
        .find(|row| row["id"] == session_key_hash)
        .expect("two-follow-up row");
    assert_eq!(row["evidence_status"], "observed");
    assert_json_dollars(&row["total_spent"], 21_000);
    assert_json_dollars(&row["total_avoided"], 69_000);
    assert_json_dollars(&row["net_pnl"], 48_000);

    let (detail_status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, session_key_hash),
    )
    .await;
    assert_eq!(
        detail_status,
        StatusCode::OK,
        "two-follow-up detail: {detail:?}"
    );
    assert_eq!(detail["evidence_status"], "observed");
    assert_json_dollars(&detail["total_spent"], 21_000);
    assert_json_dollars(&detail["total_avoided"], 69_000);
    assert_json_dollars(&detail["net_pnl"], 48_000);
    assert_eq!(detail["is_last_pending"], false);
    let turns = detail["turns"]
        .as_array()
        .expect("two-follow-up detail turns");
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0]["time_ms"], json!((now_unix_secs() + 1) * 1_000));
    assert_eq!(
        turns[0]["label"],
        "saved cycle (savings credited to another renewal)"
    );
    assert_eq!(turns[0]["evidence_status"], "observed");
    assert_eq!(turns[0]["pending"], false);
    assert_eq!(turns[0]["followed_up"], false);
    assert_json_dollars(&turns[0]["pnl"], -15_000);
    assert_eq!(turns[1]["time_ms"], json!(now_unix_secs() * 1_000));
    assert_eq!(turns[1]["label"], "cache used by follow-up");
    assert_eq!(turns[1]["followed_up"], true);
    assert_eq!(turns[1]["evidence_status"], "observed");
    assert_eq!(turns[1]["pending"], false);
    assert_json_dollars(&turns[1]["pnl"], 63_000);
}

#[test]
fn active_multi_turn_and_cycle_history_keep_pending_parity() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::active_multi_turn_and_cycle_history_keep_pending_parity";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(active_multi_turn_and_cycle_history_keep_pending_parity_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn active_multi_turn_and_cycle_history_keep_pending_parity_case() {
    install_regression_catalog();

    let (_multi_turn_directory, multi_turn_storage, multi_turn_state, multi_turn_principal_id) =
        create_principal_id().await;
    seed_session(
        &multi_turn_storage,
        &multi_turn_principal_id,
        "active-multi-turn",
        CYCLE_ONE,
        false,
    )
    .await;
    for (source_ref_id, ts, hit_miss, cost_micros) in [
        ("active-multi-turn-old", now_unix_secs(), "hit", 6_000),
        (
            "active-multi-turn-latest",
            now_unix_secs() + 1,
            "miss",
            15_000,
        ),
    ] {
        append_turn(
            &multi_turn_storage,
            AppendTurnParams {
                principal_id: &multi_turn_principal_id,
                session_key_hash: "active-multi-turn",
                cycle_id: CYCLE_ONE,
                source_ref_id,
                ts,
                cache_read_input_tokens: 20_000,
                cost_micros,
                hit_miss,
                with_follow_up: false,
            },
        )
        .await;
    }
    let (multi_turn_status, multi_turn_body) = get_json(
        &multi_turn_state,
        &format!("/admin/v1/principals/{multi_turn_principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        multi_turn_status,
        StatusCode::OK,
        "active multi-turn list: {multi_turn_body:?}"
    );
    assert_eq!(multi_turn_body["summary"]["evidence_status"], "pending");
    assert_json_dollars(&multi_turn_body["summary"]["total_spent"], 21_000);
    assert_eq!(multi_turn_body["summary"]["retained_successful_hits"], 1);
    assert_json_dollars(&multi_turn_body["summary"]["cost_saved"], -21_000);
    assert_json_dollars(&multi_turn_body["summary"]["total_avoided"], 0);
    let multi_turn_row = multi_turn_body["rows"]
        .as_array()
        .expect("active multi-turn rows")
        .iter()
        .find(|row| row["id"] == "active-multi-turn")
        .expect("active multi-turn row");
    assert_eq!(multi_turn_row["evidence_status"], "pending");
    assert_json_dollars(&multi_turn_row["total_spent"], 21_000);
    assert_json_dollars(&multi_turn_row["net_pnl"], -21_000);
    assert_json_dollars(&multi_turn_row["total_avoided"], 0);

    let (multi_turn_detail_status, multi_turn_detail) = get_json(
        &multi_turn_state,
        &keepalive_detail_uri(&multi_turn_principal_id, "active-multi-turn"),
    )
    .await;
    assert_eq!(
        multi_turn_detail_status,
        StatusCode::OK,
        "active multi-turn detail: {multi_turn_detail:?}"
    );
    assert_eq!(multi_turn_detail["evidence_status"], "pending");
    assert_json_dollars(&multi_turn_detail["total_spent"], 21_000);
    assert_json_dollars(&multi_turn_detail["net_pnl"], -21_000);
    assert_json_dollars(&multi_turn_detail["total_avoided"], 0);
    assert_eq!(multi_turn_detail["is_last_pending"], true);
    let multi_turns = multi_turn_detail["turns"]
        .as_array()
        .expect("active multi-turn detail turns");
    assert_eq!(multi_turns.len(), 2);
    assert_eq!(multi_turns[0]["pending"], true);
    assert_eq!(multi_turns[1]["pending"], false);

    let (_historical_directory, historical_storage, historical_state, historical_principal_id) =
        create_principal_id().await;
    seed_session(
        &historical_storage,
        &historical_principal_id,
        "historical-active-pending",
        CYCLE_ONE,
        false,
    )
    .await;
    append_turn(
        &historical_storage,
        AppendTurnParams {
            principal_id: &historical_principal_id,
            session_key_hash: "historical-active-pending",
            cycle_id: CYCLE_ONE,
            source_ref_id: "historical-active-pending-old",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    let mut replacement = cache_keepalive_replace_request(
        &historical_principal_id,
        "historical-active-pending",
        now_unix_secs() + 2,
        now_unix_secs() + 302,
    );
    replacement.cycle_id = CYCLE_TWO;
    historical_storage
        .replace_from_real_request_fenced(&replacement, None)
        .await
        .expect("replace with current cycle");
    append_turn(
        &historical_storage,
        AppendTurnParams {
            principal_id: &historical_principal_id,
            session_key_hash: "historical-active-pending",
            cycle_id: CYCLE_TWO,
            source_ref_id: "historical-active-pending-current",
            ts: now_unix_secs() + 3,
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    let (historical_status, historical_body) = get_json(
        &historical_state,
        &format!("/admin/v1/principals/{historical_principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        historical_status,
        StatusCode::OK,
        "historical active list: {historical_body:?}"
    );
    assert_eq!(historical_body["summary"]["evidence_status"], "pending");
    assert_json_dollars(&historical_body["summary"]["total_spent"], 12_000);
    assert_json_dollars(&historical_body["summary"]["cost_saved"], -12_000);
    assert_json_dollars(&historical_body["summary"]["total_avoided"], 0);
    let (historical_detail_status, historical_detail) = get_json(
        &historical_state,
        &keepalive_detail_uri(&historical_principal_id, "historical-active-pending"),
    )
    .await;
    assert_eq!(
        historical_detail_status,
        StatusCode::OK,
        "historical active detail: {historical_detail:?}"
    );
    assert_eq!(historical_detail["evidence_status"], "pending");
    assert_json_dollars(&historical_detail["total_spent"], 12_000);
    assert_json_dollars(&historical_detail["net_pnl"], -12_000);
    assert_json_dollars(&historical_detail["total_avoided"], 0);
    assert_eq!(historical_detail["turns"].as_array().unwrap().len(), 2);
    assert_eq!(historical_detail["turns"][0]["pending"], true);
    assert_eq!(historical_detail["turns"][1]["pending"], false);

    let (_follow_ups_directory, follow_ups_storage, follow_ups_state, follow_ups_principal_id) =
        create_principal_id().await;
    seed_session(
        &follow_ups_storage,
        &follow_ups_principal_id,
        "active-multiple-follow-ups",
        CYCLE_ONE,
        false,
    )
    .await;
    for (source_ref_id, ts) in [
        ("active-multiple-follow-ups-first", now_unix_secs()),
        ("active-multiple-follow-ups-latest", now_unix_secs() + 1),
    ] {
        append_turn(
            &follow_ups_storage,
            AppendTurnParams {
                principal_id: &follow_ups_principal_id,
                session_key_hash: "active-multiple-follow-ups",
                cycle_id: CYCLE_ONE,
                source_ref_id,
                ts,
                cache_read_input_tokens: 20_000,
                cost_micros: 6_000,
                hit_miss: "hit",
                with_follow_up: true,
            },
        )
        .await;
    }
    let (follow_ups_status, follow_ups_body) = get_json(
        &follow_ups_state,
        &format!("/admin/v1/principals/{follow_ups_principal_id}/cache-keepalive?limit=10"),
    )
    .await;
    assert_eq!(
        follow_ups_status,
        StatusCode::OK,
        "multiple follow-up list: {follow_ups_body:?}"
    );
    assert_eq!(follow_ups_body["summary"]["evidence_status"], "observed");
    assert_json_dollars(&follow_ups_body["summary"]["total_spent"], 12_000);
    assert_json_dollars(&follow_ups_body["summary"]["cost_saved"], 57_000);
    assert_json_dollars(&follow_ups_body["summary"]["total_avoided"], 69_000);
    let (follow_ups_detail_status, follow_ups_detail) = get_json(
        &follow_ups_state,
        &keepalive_detail_uri(&follow_ups_principal_id, "active-multiple-follow-ups"),
    )
    .await;
    assert_eq!(
        follow_ups_detail_status,
        StatusCode::OK,
        "multiple follow-up detail: {follow_ups_detail:?}"
    );
    let follow_up_turns = follow_ups_detail["turns"]
        .as_array()
        .expect("multiple follow-up detail turns");
    assert_eq!(follow_up_turns.len(), 2);
    assert_eq!(follow_up_turns[0]["pending"], false);
    assert_eq!(follow_up_turns[0]["followed_up"], false);
    assert_eq!(follow_up_turns[1]["pending"], false);
    assert_eq!(follow_up_turns[1]["followed_up"], true);
}

#[test]
fn summary_respects_horizon_and_ignores_follow_up_only_evidence() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::summary_respects_horizon_and_ignores_follow_up_only_evidence";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(summary_respects_horizon_and_ignores_follow_up_only_evidence_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn summary_respects_horizon_and_ignores_follow_up_only_evidence_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;

    sqlx::query(
        "INSERT INTO cache_keepalive_evidence
         (evidence_id, cycle_id, evidence_kind, request_start_ms, prefix_fingerprint,
          prefix_hash, prefix_policy_version, prefix_schema_version, principal_id,
          upstream_id, model, ttl, hit_miss, cache_read_input_tokens, cost_micros,
          request_ref, event_ref, created_at_ms)
         VALUES ('follow-up-only', NULL, 'follow_up', ?, 'fp', 'prefix', 'policy', 'schema',
                 ?, ?, ?, '5m', 'hit', 20000, 6000, 'req-1', 'ev-1', ?)",
    )
    .bind(i64::try_from(now_unix_secs() * 1_000).unwrap())
    .bind(&principal_id)
    .bind(UPSTREAM_ID.to_string())
    .bind(MODEL)
    .bind(i64::try_from(now_unix_secs() * 1_000).unwrap())
    .execute(storage.pool())
    .await
    .expect("insert follow-up-only evidence");

    let (status, empty_summary) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?limit=0"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        empty_summary["summary"]["retained_from_ms"].is_null(),
        "follow_up-only evidence must not populate retained_from_ms: {empty_summary:?}"
    );

    let old_ts = now_unix_secs() - 3 * 24 * 60 * 60;
    let mut old_decision =
        cache_keepalive_decision(&principal_id, "legacy-old-turn", old_ts * 1_000);
    old_decision.session_key_hash = Some("legacy-session".to_owned());
    old_decision.upstream_id = UPSTREAM_ID;
    storage
        .append_request_event_with_projections(
            &RequestEvent {
                ts: old_ts,
                ts_ms: Some(old_ts * 1_000),
                request_id: "req-legacy-old".to_owned(),
                source_kind: Some("renewal".to_owned()),
                source_ref_id: Some("legacy-old-turn".to_owned()),
                event_id: Some("ev-legacy-old".to_owned()),
                principal_id: Some(principal_id.clone()),
                upstream_id: Some(UPSTREAM_ID),
                model: Some(MODEL.to_owned()),
                status: 200,
                duration_ms: 1,
                ..RequestEvent::default()
            },
            &RequestEventProjections {
                turn: Some(CacheKeepaliveTurnRow {
                    source_ref_id: "legacy-old-turn".to_owned(),
                    session_key_hash: "legacy-session".to_owned(),
                    principal_id: principal_id.clone(),
                    accounting_key_id: None,
                    upstream_id: UPSTREAM_ID,
                    cycle_id: None,
                    model: MODEL.to_owned(),
                    input_tokens: 0,
                    output_tokens: 0,
                    cache_creation_input_tokens: 0,
                    cache_creation_input_tokens_5m: 0,
                    cache_creation_input_tokens_1h: 0,
                    cache_read_input_tokens: 20_000,
                    cost_micros: Some(15_000),
                    hit_miss: "hit".to_owned(),
                    ts: old_ts,
                }),
                decision: old_decision,
                evidence: Vec::new(),
            },
        )
        .await
        .expect("seed legacy old turn");

    seed_session(&storage, &principal_id, "recent-observed", CYCLE_ONE, true).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "recent-observed",
            cycle_id: CYCLE_ONE,
            source_ref_id: "recent-observed-turn",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 6_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;

    let (status_24h, body_24h) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?horizon=24h&limit=10"),
    )
    .await;
    assert_eq!(status_24h, StatusCode::OK);
    assert_eq!(body_24h["summary"]["retained_successful_hits"], 1);
    assert_eq!(body_24h["summary"]["evidence_status"], "observed");
    assert_json_dollars(&body_24h["summary"]["total_spent"], 6_000);
    assert_json_dollars(&body_24h["summary"]["total_avoided"], 69_000);
    assert_json_dollars(&body_24h["summary"]["cost_saved"], 63_000);

    let (status_7d, body_7d) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?horizon=7d&limit=10"),
    )
    .await;
    assert_eq!(status_7d, StatusCode::OK);
    assert_eq!(body_7d["summary"]["retained_successful_hits"], 2);
    assert_eq!(body_7d["summary"]["evidence_status"], "unknown");
    assert_json_dollars(&body_7d["summary"]["total_spent"], 21_000);
    // Missing evidence qualifies the header, but known savings and all known
    // spend remain visible.
    assert_json_dollars(&body_7d["summary"]["cost_saved"], 48_000);
    assert_json_dollars(&body_7d["summary"]["total_avoided"], 69_000);
    assert_eq!(body_7d["summary"]["unknown_cycles"], 1);
}

async fn delete_turn_evidence(storage: &cc_lb_storage_sqlite::SqliteStorage, source_ref_id: &str) {
    sqlx::query("DELETE FROM cache_keepalive_evidence WHERE event_ref = ?")
        .bind(source_ref_id)
        .execute(storage.pool())
        .await
        .expect("delete cache keepalive evidence");
}
async fn append_not_tracked_decision(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    principal_id: &str,
    source_ref_id: &str,
    ts: u64,
    ttl: CacheTtl,
    error: Option<&str>,
) {
    let mut decision =
        cache_keepalive_decision(principal_id, source_ref_id, ts.saturating_mul(1_000));
    decision.decision = "not_tracked".to_owned();
    decision.reason = format!("decision fixture {source_ref_id}");
    decision.ttl = ttl;
    decision.error = error.map(ToOwned::to_owned);
    storage
        .append_request_event_with_projections(
            &RequestEvent {
                ts,
                ts_ms: Some(ts.saturating_mul(1_000)),
                request_id: format!("request-{source_ref_id}"),
                source_kind: Some("cache_keepalive_decision".to_owned()),
                source_ref_id: Some(source_ref_id.to_owned()),
                event_id: Some(format!("event-{source_ref_id}")),
                principal_id: Some(principal_id.to_owned()),
                upstream_id: Some(UPSTREAM_ID),
                model: Some(MODEL.to_owned()),
                status: 200,
                duration_ms: 1,
                ..RequestEvent::default()
            },
            &RequestEventProjections {
                turn: None,
                decision,
                evidence: Vec::new(),
            },
        )
        .await
        .expect("append decision fixture");
}

async fn fetch_all_keepalive_pages(
    state: &cc_lb_admin::AdminState,
    principal_id: &str,
    horizon: &str,
) -> (Value, Vec<Value>) {
    let mut cursor = None;
    let mut summary = Value::Null;
    let mut rows = Vec::new();
    loop {
        let mut uri = format!(
            "/admin/v1/principals/{principal_id}/cache-keepalive?horizon={horizon}&limit=2"
        );
        if let Some(cursor_value) = cursor.as_deref() {
            uri.push_str("&cursor=");
            uri.push_str(cursor_value);
        }
        let (status, body) = get_json(state, &uri).await;
        assert_eq!(status, StatusCode::OK, "paged list: {body:?}");
        if summary.is_null() {
            summary = body["summary"].clone();
        }
        rows.extend(body["rows"].as_array().expect("paged rows").iter().cloned());
        cursor = body["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return (summary, rows);
        }
    }
}
async fn fetch_visible_pages(
    state: &cc_lb_admin::AdminState,
    principal_id: &str,
    horizon: &str,
    limit: u32,
) -> (Value, Value, Vec<Value>) {
    let mut cursor = None;
    let mut summary = Value::Null;
    let mut groups = Value::Null;
    let mut rows = Vec::new();
    let mut first_page = true;
    loop {
        let mut uri = format!(
            "/admin/v1/principals/{principal_id}/cache-keepalive?horizon={horizon}&status=visible&limit={limit}"
        );
        if let Some(cursor_value) = cursor.as_deref() {
            uri.push_str("&cursor=");
            uri.push_str(cursor_value);
        }
        let (status, body) = get_json(state, &uri).await;
        assert_eq!(status, StatusCode::OK, "visible paged list: {body:?}");
        if first_page {
            summary = body["summary"].clone();
            groups = body["groups"].clone();
            assert!(summary.is_object(), "overview summary: {body:?}");
            assert!(groups.is_array(), "overview groups: {body:?}");
            first_page = false;
        } else {
            assert!(
                body.get("summary").is_none() || body["summary"].is_null(),
                "cursor page must omit summary: {body:?}"
            );
            assert!(
                body.get("groups").is_none() || body["groups"].is_null(),
                "cursor page must omit groups: {body:?}"
            );
        }
        rows.extend(
            body["rows"]
                .as_array()
                .expect("visible paged rows")
                .iter()
                .cloned(),
        );
        cursor = body["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            return (summary, groups, rows);
        }
    }
}

fn sum_group_micros(groups: &Value, field: &str) -> Option<i64> {
    groups
        .as_array()?
        .iter()
        .map(|group| {
            group[field]
                .as_f64()
                .map(|value| (value * 1_000_000.0).round() as i64)
        })
        .try_fold(0_i64, |total, value| value.map(|value| total + value))
}

#[test]
fn q2_visible_groups_cover_all_pages_and_are_limit_independent() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::q2_visible_groups_cover_all_pages_and_are_limit_independent";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build visible groups runtime")
            .block_on(q2_visible_groups_cover_all_pages_and_are_limit_independent_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn q2_visible_groups_cover_all_pages_and_are_limit_independent_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;

    seed_session(&storage, &principal_id, "old-and-new", CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "old-and-new",
            cycle_id: Uuid::from_u128(0x0101),
            source_ref_id: "old-and-new-old-visible",
            ts: now_unix_secs().saturating_sub(3 * 86_400),
            cache_read_input_tokens: 20_000,
            cost_micros: 7_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "old-and-new",
            cycle_id: CYCLE_ONE,
            source_ref_id: "old-and-new-new-visible",
            ts: now_unix_secs().saturating_sub(1_800),
            cache_read_input_tokens: 20_000,
            cost_micros: 11_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;

    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "purged-with-evidence",
            cycle_id: Uuid::from_u128(0x0103),
            source_ref_id: "purged-with-evidence-visible",
            ts: now_unix_secs().saturating_sub(1_200),
            cache_read_input_tokens: 20_000,
            cost_micros: 13_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "purged-without-evidence",
            cycle_id: Uuid::from_u128(0x0104),
            source_ref_id: "purged-without-evidence-visible",
            ts: now_unix_secs().saturating_sub(900),
            cache_read_input_tokens: 20_000,
            cost_micros: 17_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "purged-without-evidence-visible").await;

    seed_session(
        &storage,
        &principal_id,
        "pending-session",
        Uuid::from_u128(0x0105),
        false,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "pending-session",
            cycle_id: Uuid::from_u128(0x0105),
            source_ref_id: "pending-session-visible",
            ts: now_unix_secs().saturating_sub(600),
            cache_read_input_tokens: 20_000,
            cost_micros: 19_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;

    seed_session(
        &storage,
        &principal_id,
        "unknown-session",
        Uuid::from_u128(0x0106),
        false,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "unknown-session",
            cycle_id: Uuid::from_u128(0x0106),
            source_ref_id: "unknown-session-visible",
            ts: now_unix_secs().saturating_sub(300),
            cache_read_input_tokens: 20_000,
            cost_micros: 23_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "unknown-session-visible").await;

    append_not_tracked_decision(
        &storage,
        &principal_id,
        "hidden-not-tracked-decision",
        now_unix_secs().saturating_sub(100),
        CacheTtl::Ttl5m,
        None,
    )
    .await;
    append_not_tracked_decision(
        &storage,
        &principal_id,
        "visible-12h-clean-decision",
        now_unix_secs().saturating_sub(90),
        CacheTtl::Ttl12h,
        None,
    )
    .await;
    append_not_tracked_decision(
        &storage,
        &principal_id,
        "visible-12h-error-decision",
        now_unix_secs().saturating_sub(80),
        CacheTtl::Ttl12h,
        Some("decision fixture error"),
    )
    .await;

    for horizon in ["1h", "24h", "all"] {
        let (summary, groups, rows) = fetch_visible_pages(&state, &principal_id, horizon, 2).await;
        let group_rows = groups.as_array().expect("groups array");
        let group_sessions: u64 = group_rows
            .iter()
            .map(|group| group["sessions"].as_u64().expect("group session count"))
            .sum();
        assert_eq!(
            group_sessions,
            rows.len() as u64,
            "{horizon}: groups must count every visible row"
        );
        let group_keys = group_rows
            .iter()
            .map(|group| group["key"].as_str().expect("group key"))
            .collect::<std::collections::BTreeSet<_>>();
        assert!(
            rows.iter().all(|row| {
                group_keys.contains(row["group_key"].as_str().expect("row group key"))
            }),
            "{horizon}: every row must reference a group"
        );
        assert!(
            rows.iter()
                .all(|row| !row["id"].as_str().unwrap().contains("hidden-not-tracked")),
            "{horizon}: hidden decisions must not be listed"
        );
        assert!(
            rows.iter()
                .any(|row| row["id"] == "visible-12h-clean-decision")
                && rows
                    .iter()
                    .any(|row| row["id"] == "visible-12h-error-decision"),
            "{horizon}: visible 12h decisions must be listed"
        );
        let group_spent = sum_group_micros(&groups, "total_spent").expect("group spent");
        let unlisted_spent = (summary["unlisted_spent"].as_f64().expect("unlisted spent")
            * 1_000_000.0)
            .round() as i64;
        assert_json_dollars(&summary["total_spent"], group_spent + unlisted_spent);
        if let (Some(group_net), Some(unlisted_net), Some(cost_saved)) = (
            sum_group_micros(&groups, "net_pnl"),
            summary["unlisted_net"]
                .as_f64()
                .map(|value| (value * 1_000_000.0).round() as i64),
            summary["cost_saved"]
                .as_f64()
                .map(|value| (value * 1_000_000.0).round() as i64),
        ) {
            assert_eq!(
                group_net + unlisted_net,
                cost_saved,
                "{horizon}: group net invariant"
            );
        }
    }

    let (_summary_one, groups_one, _rows_one) =
        fetch_visible_pages(&state, &principal_id, "24h", 1).await;
    let (_summary_many, groups_many, _rows_many) =
        fetch_visible_pages(&state, &principal_id, "24h", 50).await;
    assert_eq!(
        groups_one, groups_many,
        "overview groups must not depend on first-page limit"
    );
}

fn sum_json_micros(rows: &[Value], field: &str) -> i64 {
    rows.iter()
        .filter_map(|row| row[field].as_f64())
        .map(|value| (value * 1_000_000.0).round() as i64)
        .sum()
}

#[test]
fn header_avoided_rounds_per_renewal_like_rows() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::header_avoided_rounds_per_renewal_like_rows";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build rounding runtime")
            .block_on(header_avoided_rounds_per_renewal_like_rows_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn header_avoided_rounds_per_renewal_like_rows_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    // Two followed-up 1-token renewals: each prices to a fraction of a
    // microdollar, so summing tokens before rounding would disagree with rows.
    for (index, session) in ["tiny-one", "tiny-two"].into_iter().enumerate() {
        let cycle_id = Uuid::from_u128(0x0201 + index as u128);
        seed_session(&storage, &principal_id, session, cycle_id, true).await;
        append_turn(
            &storage,
            AppendTurnParams {
                principal_id: &principal_id,
                session_key_hash: session,
                cycle_id,
                source_ref_id: &format!("{session}-turn"),
                ts: now_unix_secs().saturating_sub(60),
                cache_read_input_tokens: 1,
                cost_micros: 0,
                hit_miss: "hit",
                with_follow_up: true,
            },
        )
        .await;
    }
    let (summary, rows) = fetch_all_keepalive_pages(&state, &principal_id, "24h").await;
    let row_avoided = sum_json_micros(&rows, "total_avoided");
    assert!(row_avoided > 0, "rows must credit the follow-ups: {rows:?}");
    assert_json_dollars(&summary["total_avoided"], row_avoided);
    assert_json_dollars(&summary["cost_saved"], row_avoided);
}

#[test]
fn q1_q7_keepalive_contract_invariants_and_realtime_wire() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::q1_q7_keepalive_contract_invariants_and_realtime_wire";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build q1-q7 runtime")
            .block_on(q1_q7_keepalive_contract_invariants_and_realtime_wire_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn q1_q7_keepalive_contract_invariants_and_realtime_wire_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;

    seed_session(&storage, &principal_id, "old-and-new", CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "old-and-new",
            // Each real request opens a new cycle, so the old follow-up
            // belongs to an earlier cycle than the current one.
            cycle_id: Uuid::from_u128(0x0101),
            source_ref_id: "old-and-new-old",
            ts: now_unix_secs().saturating_sub(3 * 86_400),
            cache_read_input_tokens: 20_000,
            cost_micros: 7_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "old-and-new",
            cycle_id: CYCLE_ONE,
            source_ref_id: "old-and-new-new",
            ts: now_unix_secs().saturating_sub(1_800),
            cache_read_input_tokens: 20_000,
            cost_micros: 11_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;

    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "purged-with-evidence",
            cycle_id: Uuid::from_u128(0x0103),
            source_ref_id: "purged-with-evidence-turn",
            ts: now_unix_secs().saturating_sub(1_200),
            cache_read_input_tokens: 20_000,
            cost_micros: 13_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "purged-without-evidence",
            cycle_id: Uuid::from_u128(0x0104),
            source_ref_id: "purged-without-evidence-turn",
            ts: now_unix_secs().saturating_sub(900),
            cache_read_input_tokens: 20_000,
            cost_micros: 17_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "purged-without-evidence-turn").await;

    seed_session(
        &storage,
        &principal_id,
        "pending-session",
        Uuid::from_u128(0x0105),
        false,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "pending-session",
            cycle_id: Uuid::from_u128(0x0105),
            source_ref_id: "pending-session-turn",
            ts: now_unix_secs().saturating_sub(600),
            cache_read_input_tokens: 20_000,
            cost_micros: 19_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;

    seed_session(
        &storage,
        &principal_id,
        "unknown-session",
        Uuid::from_u128(0x0106),
        false,
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "unknown-session",
            cycle_id: Uuid::from_u128(0x0106),
            source_ref_id: "unknown-session-turn",
            ts: now_unix_secs().saturating_sub(300),
            cache_read_input_tokens: 20_000,
            cost_micros: 23_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "unknown-session-turn").await;

    for horizon in ["1h", "24h", "all"] {
        let (summary, rows) = fetch_all_keepalive_pages(&state, &principal_id, horizon).await;
        let spent = sum_json_micros(&rows, "total_spent");
        let unknown_rows = rows
            .iter()
            .filter(|row| row["evidence_status"] == "unknown")
            .collect::<Vec<_>>();
        assert!(
            !unknown_rows.is_empty(),
            "fixture must retain unknown cycle rows: {rows:?}"
        );
        for row in unknown_rows {
            assert!(row["net_pnl"].is_null(), "{row:?}");
            assert!(row["total_avoided"].is_null(), "{row:?}");
        }
        assert!(
            summary["unknown_cycles"]
                .as_u64()
                .is_some_and(|count| count > 0)
        );
        let unlisted_spent =
            (summary["unlisted_spent"].as_f64().unwrap() * 1_000_000.0).round() as i64;
        assert_json_dollars(&summary["total_spent"], spent + unlisted_spent);
        // The header sums known savings and subtracts all known spend, including
        // unknown-evidence rows whose own avoided/net values remain null.
        let avoided = sum_json_micros(&rows, "total_avoided");
        assert_json_dollars(&summary["total_avoided"], avoided);
        assert_json_dollars(&summary["cost_saved"], avoided - spent - unlisted_spent);
        assert!(summary.get("renewals_fired").is_none());
        assert!(summary.get("resolved_cost_saved").is_none());
        assert!(summary.get("resolved_total_avoided").is_none());
        assert!(summary["unlisted_sessions"].is_number());
        assert!(summary["unlisted_renewals"].is_number());
        assert!(summary["unlisted_spent"].is_number());
        assert_json_dollars(&summary["unlisted_net"], -unlisted_spent);
    }

    // A deleted session whose renewal cost is unknown cannot state its net.
    sqlx::query("UPDATE cache_keepalive_turns SET cost_known = 0 WHERE source_ref_id = ?")
        .bind("purged-without-evidence-turn")
        .execute(storage.pool())
        .await
        .expect("mark unlisted cost unknown");
    let (summary, _rows) = fetch_all_keepalive_pages(&state, &principal_id, "24h").await;
    assert!(summary["unlisted_net"].is_null(), "{summary:?}");
    assert!(summary["cost_saved"].is_null(), "{summary:?}");
}

#[test]
fn q2_q3_horizon_money_and_membership_boundary() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::q2_q3_horizon_money_and_membership_boundary";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build q2-q3 runtime")
            .block_on(q2_q3_horizon_money_and_membership_boundary_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn q2_q3_horizon_money_and_membership_boundary_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    seed_session(&storage, &principal_id, "horizon-scoped", CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "horizon-scoped",
            cycle_id: CYCLE_ONE,
            source_ref_id: "horizon-old",
            ts: now_unix_secs().saturating_sub(2 * 86_400),
            cache_read_input_tokens: 20_000,
            cost_micros: 31_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "horizon-scoped",
            cycle_id: CYCLE_ONE,
            source_ref_id: "horizon-new",
            ts: now_unix_secs().saturating_sub(1_800),
            cache_read_input_tokens: 20_000,
            cost_micros: 37_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;
    let (summary_24h, rows_24h) = fetch_all_keepalive_pages(&state, &principal_id, "24h").await;
    assert_eq!(rows_24h.len(), 1);
    assert_json_dollars(&rows_24h[0]["total_spent"], 37_000);
    assert_json_dollars(&summary_24h["total_spent"], 37_000);
    let (_summary_all, rows_all) = fetch_all_keepalive_pages(&state, &principal_id, "all").await;
    assert_eq!(rows_all.len(), 1);
    assert_json_dollars(&rows_all[0]["total_spent"], 68_000);

    sqlx::query(
        "UPDATE cache_keepalive_sessions SET last_message_at_ms = ? WHERE session_key_hash = ?",
    )
    .bind((now_unix_secs().saturating_sub(2 * 86_400) * 1_000) as i64)
    .bind("horizon-scoped")
    .execute(storage.pool())
    .await
    .expect("freeze old last message timestamp");
    let (_summary_membership, rows_membership) =
        fetch_all_keepalive_pages(&state, &principal_id, "24h").await;
    assert_eq!(
        rows_membership
            .iter()
            .filter(|row| row["id"] == "horizon-scoped")
            .count(),
        1
    );
    seed_session(&storage, &principal_id, "boundary-scoped", CYCLE_TWO, false).await;
    for (source_ref_id, ts, cost_micros) in [
        (
            "boundary-included",
            now_unix_secs().saturating_sub(3_600),
            5_000,
        ),
        (
            "boundary-excluded",
            now_unix_secs().saturating_sub(3_601),
            7_000,
        ),
    ] {
        append_turn(
            &storage,
            AppendTurnParams {
                principal_id: &principal_id,
                session_key_hash: "boundary-scoped",
                cycle_id: CYCLE_TWO,
                source_ref_id,
                ts,
                cache_read_input_tokens: 20_000,
                cost_micros,
                hit_miss: "hit",
                with_follow_up: true,
            },
        )
        .await;
    }
    let (boundary_status, boundary_detail) = get_json(
        &state,
        &format!(
            "{}&horizon=1h",
            keepalive_detail_uri(&principal_id, "boundary-scoped")
        ),
    )
    .await;
    assert_eq!(boundary_status, StatusCode::OK);
    assert_json_dollars(&boundary_detail["total_spent"], 5_000);
}

#[test]
fn q4_q5_unknown_and_pending_realtime_money_and_gap_labels() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::q4_q5_unknown_and_pending_realtime_money_and_gap_labels";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build q4-q5 runtime")
            .block_on(q4_q5_unknown_and_pending_realtime_money_and_gap_labels_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn q4_q5_unknown_and_pending_realtime_money_and_gap_labels_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    // Terminal, so the gap is closed and its ending depends only on evidence.
    seed_session(&storage, &principal_id, "unknown-label", CYCLE_ONE, true).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "unknown-label",
            cycle_id: CYCLE_ONE,
            source_ref_id: "unknown-label-turn",
            ts: now_unix_secs().saturating_sub(300),
            cache_read_input_tokens: 20_000,
            cost_micros: 41_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "unknown-label-turn").await;
    let (status, detail) = get_json(
        &state,
        &format!(
            "{}&horizon=24h",
            keepalive_detail_uri(&principal_id, "unknown-label")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "unknown detail: {detail:?}");
    assert!(detail["net_pnl"].is_null());
    assert!(detail["total_avoided"].is_null());
    assert_json_dollars(&detail["total_spent"], 41_000);
    assert!(detail["turns"][0]["pnl"].is_null());
    assert_ne!(detail["turns"][0]["label"], "no follow-up");
    assert_eq!(detail["gaps"][0]["ending_kind"], "followup_unknown");

    seed_session(&storage, &principal_id, "pending-label", CYCLE_ONE, false).await;
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "pending-label",
            cycle_id: CYCLE_ONE,
            source_ref_id: "pending-label-turn",
            ts: now_unix_secs().saturating_sub(200),
            cache_read_input_tokens: 20_000,
            cost_micros: 43_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    let (summary, _) = fetch_all_keepalive_pages(&state, &principal_id, "24h").await;
    assert_json_dollars(&summary["cost_saved"], -84_000);
    assert_json_dollars(&summary["total_avoided"], 0);
    assert_eq!(summary["evidence_status"], "unknown");
    assert!(
        summary["unknown_cycles"]
            .as_u64()
            .is_some_and(|count| count > 0)
    );
    assert_json_dollars(&summary["total_spent"], 84_000);
    let (status, pending) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "pending-label"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_json_dollars(&pending["net_pnl"], -43_000);
    assert_json_dollars(&pending["total_avoided"], 0);
    assert_eq!(pending["is_last_pending"], true);
    assert_eq!(pending["gaps"][0]["ending_kind"], "scheduled_waiting");
    let (status, _body) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "missing-keepalive-id"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn q6_terminal_states_and_status_filters_match_rows() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::q6_terminal_states_and_status_filters_match_rows";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build q6 runtime")
            .block_on(q6_terminal_states_and_status_filters_match_rows_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn q6_terminal_states_and_status_filters_match_rows_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;

    for (id, reason, with_turn) in [
        (
            "cancelled-row",
            CacheKeepaliveTerminalReason::Cancelled,
            true,
        ),
        (
            "failed-row",
            CacheKeepaliveTerminalReason::DispatchError,
            true,
        ),
        (
            "capped-row",
            CacheKeepaliveTerminalReason::MaxRefreshes,
            true,
        ),
        (
            "not-tracked-row",
            CacheKeepaliveTerminalReason::Cancelled,
            false,
        ),
    ] {
        seed_session(&storage, &principal_id, id, CYCLE_ONE, false).await;
        if with_turn {
            append_turn(
                &storage,
                AppendTurnParams {
                    principal_id: &principal_id,
                    session_key_hash: id,
                    cycle_id: CYCLE_ONE,
                    source_ref_id: id,
                    ts: now_unix_secs().saturating_sub(100),
                    cache_read_input_tokens: 20_000,
                    cost_micros: 1_000,
                    hit_miss: "hit",
                    with_follow_up: false,
                },
            )
            .await;
        }
        storage
            .mark_cache_keepalive_terminal(id, 1, reason, None, now_unix_secs() + 1)
            .await
            .expect("terminalize state fixture");
    }
    sqlx::query(
        "UPDATE cache_keepalive_sessions SET refresh_count = 1 WHERE session_key_hash IN (?, ?, ?)",
    )
    .bind("cancelled-row")
    .bind("failed-row")
    .bind("capped-row")
    .execute(storage.pool())
    .await
    .expect("set terminal filter refresh counts");

    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "purged-followed",
            cycle_id: CYCLE_ONE,
            source_ref_id: "purged-followed-turn",
            ts: now_unix_secs().saturating_sub(80),
            cache_read_input_tokens: 20_000,
            cost_micros: 1_000,
            hit_miss: "hit",
            with_follow_up: true,
        },
    )
    .await;

    let (_summary, rows) = fetch_all_keepalive_pages(&state, &principal_id, "all").await;
    let state_for = |id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("missing state row {id}"))["state"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(state_for("cancelled-row"), "cancelled");
    assert_eq!(state_for("failed-row"), "failed");
    assert_eq!(state_for("capped-row"), "capped");
    assert_eq!(state_for("not-tracked-row"), "not_tracked");
    assert_eq!(state_for("purged-followed"), "cancelled");

    for (filter, expected) in [
        ("cancelled", "cancelled"),
        ("failed", "failed"),
        ("capped", "capped"),
    ] {
        let (status, body) = get_json(
            &state,
            &format!(
                "/admin/v1/principals/{principal_id}/cache-keepalive?horizon=all&limit=2&status={filter}"
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "filtered list: {body:?}");
        let mut filtered_rows = body["rows"].as_array().cloned().unwrap_or_default();
        let mut cursor = body["next_cursor"].as_str().map(str::to_owned);
        while let Some(cursor_value) = cursor {
            let (status, page) = get_json(
                &state,
                &format!(
                    "/admin/v1/principals/{principal_id}/cache-keepalive?horizon=all&limit=2&status={filter}&cursor={cursor_value}"
                ),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            filtered_rows.extend(page["rows"].as_array().cloned().unwrap_or_default());
            cursor = page["next_cursor"].as_str().map(str::to_owned);
        }
        assert!(!filtered_rows.is_empty());
        assert!(filtered_rows.iter().all(|row| row["state"] == expected));
    }
}

#[tokio::test]
async fn legacy_cancelled_rows_never_advertise_a_scheduled_renewal() {
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    let mut request = cache_keepalive_replace_request(
        &principal_id,
        "legacy-cancelled",
        now_unix_secs(),
        now_unix_secs() + 270,
    );
    request.display_reason =
        "agent-in-turn (tool_use: `bash`) — first renewal in 4m 30s".to_owned();
    storage
        .replace_from_real_request_fenced(&request, None)
        .await
        .expect("seed session");
    storage
        .mark_cache_keepalive_terminal(
            "legacy-cancelled",
            1,
            CacheKeepaliveTerminalReason::Cancelled,
            None,
            now_unix_secs() + 1,
        )
        .await
        .expect("cancel legacy session");
    let (_, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "legacy-cancelled"),
    )
    .await;
    assert_eq!(detail["reason"], json!("Renewals ended"));
    assert!(
        !detail["reason"]
            .as_str()
            .unwrap()
            .contains("first renewal in")
    );
}

#[tokio::test]
async fn cancelled_rows_expose_persisted_causes_in_list_and_detail() {
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    for (cause, reason) in [
        ("new_request", "A new request arrived"),
        ("user_turn_detected", "The agent is waiting for the user"),
        ("snapshot_too_large", "The request snapshot is too large"),
        ("cached_prefix_too_small", "The cached prefix is too small"),
        (
            "zero_token_renewal_unsupported",
            "Zero-token renewals are unsupported",
        ),
    ] {
        let mut request = cache_keepalive_replace_request(
            &principal_id,
            cause,
            now_unix_secs(),
            now_unix_secs() + 270,
        );
        request.display_reason =
            "agent-in-turn (tool_use: `bash`) — first renewal in 4m 30s".to_owned();
        storage
            .replace_from_real_request_fenced(&request, None)
            .await
            .expect("seed session");
        assert!(
            storage
                .cancel_cache_keepalive_fenced(
                    cause,
                    None,
                    now_unix_secs(),
                    CacheKeepaliveTerminalReason::Cancelled,
                    Some(cause),
                    now_unix_secs() + 1,
                )
                .await
                .expect("cancel with cause")
        );
        let (status, detail) = get_json(&state, &keepalive_detail_uri(&principal_id, cause)).await;
        assert_eq!(status, StatusCode::OK, "{detail:?}");
        assert_eq!(detail["cancel_reason"], cause);
        assert_eq!(detail["reason"], reason);
        assert!(
            !detail["reason"]
                .as_str()
                .unwrap()
                .contains("first renewal in")
        );
    }
    let (status, list) = get_json(
        &state,
        &format!("/admin/v1/principals/{principal_id}/cache-keepalive?status=all&horizon=all",),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{list:?}");
    assert_eq!(list["rows"].as_array().unwrap().len(), 5);
    for row in list["rows"].as_array().unwrap() {
        assert_eq!(row["cancel_reason"], row["id"]);
        assert!(!row["reason"].as_str().unwrap().starts_with("Cancelled: "));
    }
}

#[tokio::test]
async fn cancelled_horizon_keeps_overview_groups_and_header_consistent() {
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    for (index, (session, age)) in [("old-cancelled", 2 * 86_400), ("recent-cancelled", 60)]
        .into_iter()
        .enumerate()
    {
        let cycle = Uuid::from_u128(0xe100 + index as u128);
        seed_session(&storage, &principal_id, session, cycle, false).await;
        append_turn(
            &storage,
            AppendTurnParams {
                principal_id: &principal_id,
                session_key_hash: session,
                cycle_id: cycle,
                source_ref_id: session,
                ts: now_unix_secs() - age,
                cache_read_input_tokens: 20_000,
                cost_micros: 6_000,
                hit_miss: "hit",
                with_follow_up: false,
            },
        )
        .await;
        storage
            .mark_cache_keepalive_terminal(
                session,
                1,
                CacheKeepaliveTerminalReason::Cancelled,
                None,
                now_unix_secs() + 1,
            )
            .await
            .expect("cancel session");
    }
    seed_session(&storage, &principal_id, "zero-cancelled", CYCLE_TWO, false).await;
    storage
        .mark_cache_keepalive_terminal(
            "zero-cancelled",
            1,
            CacheKeepaliveTerminalReason::Cancelled,
            None,
            now_unix_secs() + 1,
        )
        .await
        .expect("cancel zero-turn session");
    sqlx::query("UPDATE cache_keepalive_sessions SET refresh_count = 1 WHERE session_key_hash <> 'zero-cancelled'")
        .execute(storage.pool()).await.expect("set lifetime counters");
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "deleted-session",
            cycle_id: Uuid::from_u128(0xe102),
            source_ref_id: "deleted-turn",
            ts: now_unix_secs() - 60,
            cache_read_input_tokens: 20_000,
            cost_micros: 11_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "deleted-turn").await;
    for (horizon, expected_rows, expected_spent) in [("24h", 1, 17_000), ("all", 2, 23_000)] {
        let (summary, groups, rows) = fetch_visible_pages(&state, &principal_id, horizon, 1).await;
        assert_eq!(rows.len(), expected_rows, "{horizon}: {rows:?}");
        assert_eq!(summary["sessions_last_5m"], expected_rows as u64);
        assert_eq!(summary["unlisted_sessions"], 1);
        assert_json_dollars(&summary["total_spent"], expected_spent);
        assert_json_dollars(&summary["unlisted_spent"], 11_000);
        assert_json_dollars(
            &summary["total_spent"],
            sum_group_micros(&groups, "total_spent").unwrap() + 11_000,
        );
        assert_eq!(
            groups
                .as_array()
                .unwrap()
                .iter()
                .map(|group| group["sessions"].as_u64().unwrap())
                .sum::<u64>(),
            expected_rows as u64
        );
        assert!(rows.iter().all(|row| row["id"] != "zero-cancelled"));
        if horizon == "24h" {
            assert_eq!(rows[0]["id"], "recent-cancelled");
        }
    }
}

#[test]
fn provisional_requests_remain_visible_without_inventing_final_cancellations() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::provisional_requests_remain_visible_without_inventing_final_cancellations";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build request marker regression runtime")
            .block_on(
                provisional_requests_remain_visible_without_inventing_final_cancellations_case(),
            );
        return;
    }
    run_isolated(TEST_NAME);
}

async fn provisional_requests_remain_visible_without_inventing_final_cancellations_case() {
    install_regression_catalog();
    let (_directory, storage, state, principal_id) = create_principal_id().await;
    for (index, (session, deadline, renewal_cost)) in [
        ("fresh", 4_000_000_000, None),
        ("fresh-renewed", 4_000_000_000, Some(6_000)),
        ("incomplete", 0, None),
        ("incomplete-renewed", 0, Some(8_000)),
    ]
    .into_iter()
    .enumerate()
    {
        let cycle = Uuid::from_u128(0xf000 + index as u128);
        seed_session(&storage, &principal_id, session, cycle, false).await;
        if let Some(cost_micros) = renewal_cost {
            append_turn(
                &storage,
                AppendTurnParams {
                    principal_id: &principal_id,
                    session_key_hash: session,
                    cycle_id: cycle,
                    source_ref_id: session,
                    ts: now_unix_secs(),
                    cache_read_input_tokens: 20_000,
                    cost_micros,
                    hit_miss: "hit",
                    with_follow_up: false,
                },
            )
            .await;
            sqlx::query(
                "UPDATE cache_keepalive_sessions SET refresh_count = 1 WHERE session_key_hash = ?",
            )
            .bind(session)
            .execute(storage.pool())
            .await
            .expect("set renewal count");
        }
        assert!(
            storage
                .begin_cache_keepalive_request_fenced(session, None, now_unix_secs() + 1, deadline,)
                .await
                .expect("begin request")
        );
    }
    seed_session(
        &storage,
        &principal_id,
        "legacy",
        Uuid::from_u128(0xf100),
        false,
    )
    .await;
    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                "legacy",
                None,
                now_unix_secs() + 1,
                CacheKeepaliveTerminalReason::Cancelled,
                Some("new_request"),
                now_unix_secs() + 1,
            )
            .await
            .expect("seed final legacy cancellation")
    );
    append_turn(
        &storage,
        AppendTurnParams {
            principal_id: &principal_id,
            session_key_hash: "deleted-session",
            cycle_id: Uuid::from_u128(0xf200),
            source_ref_id: "deleted-request-turn",
            ts: now_unix_secs(),
            cache_read_input_tokens: 20_000,
            cost_micros: 11_000,
            hit_miss: "hit",
            with_follow_up: false,
        },
    )
    .await;
    delete_turn_evidence(&storage, "deleted-request-turn").await;

    for horizon in ["24h", "all"] {
        let (summary, groups, rows) = fetch_visible_pages(&state, &principal_id, horizon, 1).await;
        assert_eq!(rows.len(), 3, "{horizon}: {rows:?}");
        assert_eq!(summary["renewing_now"], 0);
        assert_eq!(summary["sessions_last_5m"], 3);
        assert_eq!(summary["unlisted_sessions"], 1);
        assert_json_dollars(&summary["total_spent"], 25_000);
        assert_json_dollars(&summary["unlisted_spent"], 11_000);
        assert_json_dollars(
            &summary["total_spent"],
            sum_group_micros(&groups, "total_spent").expect("known group spend") + 11_000,
        );
        assert_eq!(
            groups
                .as_array()
                .unwrap()
                .iter()
                .map(|group| group["sessions"].as_u64().unwrap())
                .sum::<u64>(),
            3
        );
        for row in rows {
            let id = row["id"].as_str().unwrap();
            let fresh = id.starts_with("fresh");
            assert_eq!(row["state"], if fresh { "in_request" } else { "expired" });
            assert_eq!(
                row["reason"],
                if fresh {
                    "In request"
                } else {
                    "Request did not complete before its deadline"
                }
            );
            assert!(row["cancel_reason"].is_null() && row["error"].is_null());
            assert_eq!(row["is_active"], false);
            let (status, detail) = get_json(&state, &keepalive_detail_uri(&principal_id, id)).await;
            assert_eq!(status, StatusCode::OK, "{detail:?}");
            assert_eq!(detail["state"], row["state"]);
            assert_eq!(detail["reason"], row["reason"]);
            assert!(detail["cancel_reason"].is_null() && detail["error"].is_null());
            let paid_current_cycle = id.ends_with("-renewed");
            assert_eq!(detail["is_last_pending"], paid_current_cycle);
            if paid_current_cycle {
                assert_eq!(detail["turns"][0]["pending"], true);
                assert_eq!(detail["gaps"][0]["ending_kind"], "followup_pending");
                assert_eq!(detail["follow_up_outcomes"]["pending"], 1);
                assert_eq!(detail["follow_up_outcomes"]["no_follow_up"], 0);
            } else {
                assert_eq!(detail["turns"], json!([]));
                assert_eq!(detail["gaps"], json!([]));
            }
        }
    }
    for (filter, mut expected) in [
        (
            "visible",
            vec!["fresh", "fresh-renewed", "incomplete-renewed"],
        ),
        (
            "tracked",
            vec!["fresh", "fresh-renewed", "incomplete-renewed"],
        ),
        ("in_request", vec!["fresh", "fresh-renewed"]),
        ("renewed", vec![]),
        ("expired", vec!["incomplete", "incomplete-renewed"]),
        ("scheduled", vec![]),
        ("cancelled", vec![]),
        ("failed", vec![]),
        ("not_tracked", vec!["legacy"]),
    ] {
        let (status, body) = get_json(
            &state,
            &format!(
                "/admin/v1/principals/{principal_id}/cache-keepalive?horizon=all&status={filter}"
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{filter}: {body:?}");
        let mut actual = body["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        actual.sort();
        expected.sort();
        assert_eq!(actual, expected, "{filter}");
    }
    // A true completion replaces the marker's presentation and reason.
    assert!(
        storage
            .cancel_cache_keepalive_fenced(
                "fresh-renewed",
                None,
                now_unix_secs() + 1,
                CacheKeepaliveTerminalReason::Cancelled,
                Some("user_turn_detected"),
                now_unix_secs() + 2,
            )
            .await
            .expect("finish request with a real user-turn cancellation")
    );
    let (status, detail) = get_json(
        &state,
        &keepalive_detail_uri(&principal_id, "fresh-renewed"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["state"], "cancelled");
    assert_eq!(detail["cancel_reason"], "user_turn_detected");
    assert_eq!(detail["reason"], "The agent is waiting for the user");
}

#[test]
fn session_follow_up_attribution_agrees_across_http_read_models() {
    const TEST_NAME: &str = "cache_keepalive_contracts::read_model_regressions::session_follow_up_attribution_agrees_across_http_read_models";
    if std::env::var(CHILD_ENV).as_deref() == Ok(TEST_NAME) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build isolated regression runtime")
            .block_on(session_follow_up_attribution_agrees_across_http_read_models_case());
        return;
    }
    run_isolated(TEST_NAME);
}

async fn session_follow_up_attribution_agrees_across_http_read_models_case() {
    install_regression_catalog();
    for case in 0..5 {
        let (_directory, storage, state, principal) = create_principal_id().await;
        let session_key = format!("session-follow-up-{case}");
        seed_session(&storage, &principal, &session_key, CYCLE_ONE, false).await;
        let mut latest_evidence = None;
        for ordinal in 0..2 {
            let source_ref_id = format!("session-follow-up-{case}-renewal-{ordinal}");
            let ts = now_unix_secs() - 2 + ordinal;
            let renewal = CacheKeepaliveEvidenceRow {
                evidence_id: format!("{source_ref_id}-evidence"),
                cycle_id: Some(CYCLE_ONE),
                evidence_kind: "renewal".to_owned(),
                request_start_ms: ts * 1_000,
                prefix_fingerprint: Some("renewal-fingerprint".to_owned()),
                prefix_hash: Some("renewal-prefix".to_owned()),
                prefix_policy_version: Some("policy".to_owned()),
                prefix_schema_version: Some("schema".to_owned()),
                principal_id: principal.clone(),
                upstream_id: UPSTREAM_ID,
                model: MODEL.to_owned(),
                ttl: CacheTtl::Ttl5m,
                hit_miss: Some("hit".to_owned()),
                cache_read_input_tokens: Some(20_000),
                gross_prompt_tokens: None,
                cost_micros: Some(6_000),
                request_ref: Some(format!("{source_ref_id}-request")),
                event_ref: Some(source_ref_id.clone()),
                session_key_hash: Some(session_key.clone()),
                cycle_anchor_ms: Some((ts - ordinal - 270) * 1_000),
            };
            let mut decision = cache_keepalive_decision(&principal, &source_ref_id, ts * 1_000);
            decision.session_key_hash = Some(session_key.clone());
            decision.upstream_id = UPSTREAM_ID;
            decision.decision = "reschedule".to_owned();
            decision.reason = "cache_keepalive_turn".to_owned();
            storage
                .append_request_event_with_projections(
                    &RequestEvent {
                        ts,
                        ts_ms: Some(ts * 1_000),
                        request_id: format!("{source_ref_id}-request"),
                        event_id: Some(format!("{source_ref_id}-event")),
                        principal_id: Some(principal.clone()),
                        upstream_id: Some(UPSTREAM_ID),
                        model: Some(MODEL.to_owned()),
                        source_kind: Some("renewal".to_owned()),
                        source_ref_id: Some(source_ref_id.clone()),
                        status: 200,
                        ..RequestEvent::default()
                    },
                    &RequestEventProjections {
                        turn: Some(CacheKeepaliveTurnRow {
                            source_ref_id,
                            session_key_hash: session_key.clone(),
                            principal_id: principal.clone(),
                            accounting_key_id: None,
                            upstream_id: UPSTREAM_ID,
                            cycle_id: Some(CYCLE_ONE),
                            model: MODEL.to_owned(),
                            input_tokens: 0,
                            output_tokens: 0,
                            cache_creation_input_tokens: 0,
                            cache_creation_input_tokens_5m: 0,
                            cache_creation_input_tokens_1h: 0,
                            cache_read_input_tokens: 20_000,
                            cost_micros: Some(6_000),
                            hit_miss: "hit".to_owned(),
                            ts,
                        }),
                        decision,
                        evidence: vec![renewal.clone()],
                    },
                )
                .await
                .expect("append session-key renewal");
            latest_evidence = Some(renewal);
        }
        let detail_uri = keepalive_detail_uri(&principal, &session_key);
        let (status, pending) = get_json(&state, &detail_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(pending["is_last_pending"], true);

        let mut follow_up = latest_evidence.expect("latest renewal");
        follow_up.evidence_id = format!("session-follow-up-{case}-evidence");
        follow_up.cycle_id = None;
        follow_up.evidence_kind = "follow_up".to_owned();
        follow_up.request_start_ms = (now_unix_secs() + 31) * 1_000;
        follow_up.prefix_hash = (case != 0).then(|| "serving-prefix".to_owned());
        follow_up.request_ref = Some(format!("session-follow-up-{case}-request"));
        follow_up.event_ref = None;
        follow_up.cost_micros = None;
        follow_up.cycle_anchor_ms = None;
        match case {
            0 | 1 => {}
            2 => follow_up.cache_read_input_tokens = Some(19_999),
            3 => follow_up.upstream_id = Uuid::from_u128(0xbad),
            4 => follow_up.model = "claude-opus-4-6".to_owned(),
            _ => unreachable!(),
        }
        storage
            .append_request_event_with_evidence(
                &RequestEvent {
                    ts: follow_up.request_start_ms / 1_000,
                    ts_ms: Some(follow_up.request_start_ms),
                    request_id: format!("session-follow-up-{case}-request"),
                    event_id: Some(format!("session-follow-up-{case}-event")),
                    principal_id: Some(principal.clone()),
                    status: 200,
                    ..RequestEvent::default()
                },
                &[follow_up],
            )
            .await
            .expect("append session-key follow-up");

        let proven = case < 2;
        let avoided_micros = if proven { 69_000 } else { 0 };
        let (status, detail) = get_json(&state, &detail_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["is_last_pending"], !proven, "case {case}");
        assert_eq!(detail["turns"][0]["followed_up"], false, "case {case}");
        assert_eq!(detail["turns"][0]["pending"], !proven, "case {case}");
        assert_eq!(detail["turns"][1]["followed_up"], proven, "case {case}");
        assert_json_dollars(&detail["total_avoided"], avoided_micros);
        assert_eq!(
            detail["evidence_status"],
            if proven { "observed" } else { "pending" },
            "case {case}"
        );
        for query in ["?limit=10", "?summary_only=true"] {
            let (status, list) = get_json(
                &state,
                &format!("/admin/v1/principals/{principal}/cache-keepalive{query}"),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_json_dollars(&list["summary"]["total_avoided"], avoided_micros);
            assert_json_dollars(&list["summary"]["cost_saved"], avoided_micros - 12_000);
            assert_eq!(
                list["summary"]["evidence_status"], detail["evidence_status"],
                "case {case}, query {query}"
            );
        }
    }
}
