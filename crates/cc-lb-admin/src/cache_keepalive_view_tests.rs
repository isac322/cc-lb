use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use cc_lb_pricing::{CatalogSnapshot, CatalogStatus, PriceCatalog, Pricing, UsdPerMillion};
use cc_lb_storage_api::{
    CacheKeepaliveEvidenceRecord, CacheKeepaliveSessionEntrySource, CacheKeepaliveSessionListItem,
    CacheKeepaliveSessionStatus, CacheKeepaliveTurnRecord, CacheTtl, StorageError,
};
use uuid::Uuid;

use super::{CacheKeepaliveActivitySource, derive_activity_view};
use crate::v1::principal_cache_keepalive::view::{CacheKeepaliveActivityBatch, summary_for_items};

use super::economics::{
    CacheKeepalivePnlRates, CacheKeepaliveTurnPnlInput, derive_turn_pnl, format_net_pnl,
    format_turn_pnl, rates_from_catalog,
};

const CACHE_READ_MICROS_PER_MILLION: u64 = 300_000;
const CACHE_CREATE_5M_MICROS_PER_MILLION: u64 = 3_750_000;
const CACHE_CREATE_1H_MICROS_PER_MILLION: u64 = 6_000_000;

fn rates(cache_create_micros_per_million: u64) -> CacheKeepalivePnlRates {
    CacheKeepalivePnlRates {
        avoided_micros_per_million: cache_create_micros_per_million - CACHE_READ_MICROS_PER_MILLION,
    }
}

fn pnl_sum(inputs: &[CacheKeepaliveTurnPnlInput], rates: CacheKeepalivePnlRates) -> i64 {
    inputs
        .iter()
        .map(|input| derive_turn_pnl(*input, rates).net_micros)
        .sum()
}

fn install_priced_snapshot(catalog: &PriceCatalog, payload_hash: &str) {
    let mut models = HashMap::new();
    models.insert(
        "claude-sonnet-4-5".to_owned(),
        Pricing {
            native: None,
            model: "claude-sonnet-4-5".to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(3),
            output_per_million_usd: UsdPerMillion::from_whole_usd(15),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: BTreeMap::new(),
        },
    );
    let mut cache_creation_per_million_usd = HashMap::new();
    cache_creation_per_million_usd.insert(
        "claude-sonnet-4-5".to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(
        "claude-sonnet-4-5".to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_READ_MICROS_PER_MILLION),
    );
    catalog.install_snapshot(CatalogSnapshot {
        payload_hash: payload_hash.to_owned(),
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

fn priced_catalog() -> Arc<PriceCatalog> {
    let catalog = PriceCatalog::new_empty();
    install_priced_snapshot(catalog.as_ref(), "fixture");
    catalog
}

fn summary_item(
    source: CacheKeepaliveSessionEntrySource,
    last_message_at_ms: u64,
) -> CacheKeepaliveSessionListItem {
    CacheKeepaliveSessionListItem {
        id: match source {
            CacheKeepaliveSessionEntrySource::Session => "session",
            CacheKeepaliveSessionEntrySource::Decision => "decision",
        }
        .to_owned(),
        source,
        session_key_hash: matches!(source, CacheKeepaliveSessionEntrySource::Session)
            .then(|| "session".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::nil(),
        cycle_id: None,
        last_message_at_ms,
        ttl: CacheTtl::Ttl5m,
        generation: 1,
        refresh_count: matches!(source, CacheKeepaliveSessionEntrySource::Session).then_some(2),
        has_renewal_in_horizon: matches!(source, CacheKeepaliveSessionEntrySource::Session),
        status: matches!(source, CacheKeepaliveSessionEntrySource::Session)
            .then_some(CacheKeepaliveSessionStatus::Active),
        enqueue_state: None,
        terminal_reason: None,
        cancel_reason: None,
        request_incomplete: false,
        decision: matches!(source, CacheKeepaliveSessionEntrySource::Decision)
            .then(|| "not_tracked".to_owned()),
        reason: "fixture".to_owned(),
        display_reason: None,
        error: None,
        config_snapshot: None,
    }
}

fn summary_turn(source_ref_id: &str, ts: u64) -> CacheKeepaliveTurnRecord {
    summary_turn_with(source_ref_id, ts, "claude-sonnet-4-5", 20_000)
}

fn summary_turn_with(
    source_ref_id: &str,
    ts: u64,
    model: &str,
    cache_read_input_tokens: u64,
) -> CacheKeepaliveTurnRecord {
    CacheKeepaliveTurnRecord {
        source_ref_id: source_ref_id.to_owned(),
        session_key_hash: "session".to_owned(),
        principal_id: "principal".to_owned(),
        accounting_key_id: None,
        upstream_id: Uuid::nil(),
        cycle_id: None,
        model: model.to_owned(),
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: 0,
        cache_creation_input_tokens_5m: 0,
        cache_creation_input_tokens_1h: 0,
        cache_read_input_tokens,
        cost_micros: Some(0),
        hit_miss: "hit".to_owned(),
        ts,
    }
}

#[test]
fn cache_keepalive_avoided_savings_subtract_follow_up_cache_read_cost() {
    let catalog = priced_catalog();
    for (ttl, creation_rate) in [
        (CacheTtl::Ttl5m, CACHE_CREATE_5M_MICROS_PER_MILLION),
        (CacheTtl::Ttl1h, CACHE_CREATE_1H_MICROS_PER_MILLION),
    ] {
        let pnl = derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 20_000,
                spent_micros: 6_000,
                followed_up: true,
                pending: false,
            },
            rates_from_catalog(catalog.as_ref(), "claude-sonnet-4-5", ttl, None)
                .expect("complete cache pricing"),
        );
        let expected =
            (20_000 * (creation_rate - CACHE_READ_MICROS_PER_MILLION) / 1_000_000) as i64;
        assert_eq!(pnl.avoided_micros, expected, "{ttl:?}");
        assert_eq!(pnl.net_micros, expected - 6_000, "{ttl:?}");
    }
}

#[test]
fn cache_keepalive_pnl_matches_the_frozen_multi_turn_examples() {
    // Given: the frozen mockup rates and three independently terminal outcomes.
    let renewed = [
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 12000,
            followed_up: true,
            pending: false,
        },
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 18000,
            followed_up: true,
            pending: false,
        },
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 18000,
            followed_up: false,
            pending: true,
        },
    ];
    let capped = [
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 24000,
            spent_micros: 14400,
            followed_up: true,
            pending: false,
        },
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 24000,
            spent_micros: 28800,
            followed_up: true,
            pending: false,
        },
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 24000,
            spent_micros: 43200,
            followed_up: false,
            pending: false,
        },
    ];
    let expired = [
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 32000,
            spent_micros: 28800,
            followed_up: true,
            pending: false,
        },
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 32000,
            spent_micros: 48000,
            followed_up: false,
            pending: false,
        },
    ];

    // When: the server derives each session's multi-turn P&L.
    let renewed_net = pnl_sum(&renewed, rates(CACHE_CREATE_5M_MICROS_PER_MILLION));
    let capped_net = pnl_sum(&capped, rates(CACHE_CREATE_5M_MICROS_PER_MILLION));
    let expired_net = pnl_sum(&expired, rates(CACHE_CREATE_1H_MICROS_PER_MILLION));
    let over_renewed = derive_turn_pnl(
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 84000,
            followed_up: true,
            pending: false,
        },
        rates(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );

    // Then: all frozen worked examples retain their exact microdollar values.
    assert_eq!(renewed_net, 90_000);
    assert_eq!(capped_net, 79_200);
    assert_eq!(expired_net, 105_600);
    assert_eq!(over_renewed.net_micros, -15_000);
}

#[test]
fn cache_keepalive_pnl_uses_catalog_rates_and_exact_surface_formats() {
    // Given: a real catalog-shaped rate snapshot and a pending loss.
    let catalog = priced_catalog();
    let pending = derive_turn_pnl(
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 18000,
            followed_up: false,
            pending: true,
        },
        rates(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );

    // When: the server looks up both TTL variants and formats P&L values.
    let rates_5m = rates_from_catalog(catalog.as_ref(), "claude-sonnet-4-5", CacheTtl::Ttl5m, None);
    let rates_1h = rates_from_catalog(catalog.as_ref(), "claude-sonnet-4-5", CacheTtl::Ttl1h, None);

    // Then: production derives price rates instead of embedding mock constants in the view model.
    assert_eq!(rates_5m, Some(rates(CACHE_CREATE_5M_MICROS_PER_MILLION)));
    assert_eq!(rates_1h, Some(rates(CACHE_CREATE_1H_MICROS_PER_MILLION)));
    assert_eq!(format_net_pnl(93_600), "+$0.0936");
    assert_eq!(format_net_pnl(102_000), "+$0.102");
    assert_eq!(format_turn_pnl(pending), "−$0.018 pending");
}

#[test]
fn batched_cache_keepalive_turns_preserve_serialized_summary_behavior() {
    const NOW_MS: u64 = 1_730_000_100_000;

    // Given: one renewing session, one old decision row, and the legacy per-session turn slice.
    let catalog = priced_catalog();
    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let decision = summary_item(
        CacheKeepaliveSessionEntrySource::Decision,
        NOW_MS.saturating_sub(10 * 60 * 1_000),
    );
    let turns = vec![summary_turn("older", 100), summary_turn("newer", 200)];
    let batch = CacheKeepaliveActivityBatch::from_turns(turns, Vec::new());
    let summary = summary_for_items(catalog.as_ref(), NOW_MS, &[session, decision], &batch)
        .expect("batched summary");
    assert_eq!(summary.renewing_now, 1);
    assert_eq!(summary.sessions_last_5m, 1);
    assert_eq!(summary.retained_successful_hits, 2);
    assert_eq!(summary.total_spent, 0.0);
    // The header sums known savings and all known spend; missing evidence is
    // qualified by evidence_status/unknown_cycles rather than hiding the total.
    assert_eq!(summary.total_avoided, Some(0.0));
    assert_eq!(summary.cost_saved, Some(0.0));
    assert_eq!(summary.evidence_status, "unknown");
}
#[test]
fn unknown_pricing_stays_null_and_summary_skips_it() {
    const NOW_MS: u64 = 1_730_000_100_000;
    let catalog = PriceCatalog::new_empty();
    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let turns = vec![summary_turn_with("unknown", 100, "missing-model", 20_000)];
    let activity = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session,
            session: None,
            turns: &turns,
            evidence: &[],
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert!(activity.pnl.is_none());
    assert_eq!(activity.net_pnl_display, "-");
    assert!(activity.turns[0].pnl.is_none());

    let partial_catalog = PriceCatalog::new_empty();
    let mut partial_models = HashMap::new();
    partial_models.insert(
        "partial-model".to_owned(),
        Pricing {
            native: None,
            model: "partial-model".to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(1),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            output_per_million_usd: UsdPerMillion::from_whole_usd(1),
            by_tier: BTreeMap::new(),
        },
    );
    let mut partial_read = HashMap::new();
    partial_read.insert(
        "partial-model".to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_READ_MICROS_PER_MILLION),
    );
    let mut partial_snapshot = CatalogSnapshot {
        payload_hash: "partial".to_owned(),
        fetched_at_ms: 1,
        models: partial_models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd: HashMap::new(),
        cache_read_per_million_usd: partial_read,
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates: HashMap::new(),
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    };
    partial_catalog.install_snapshot(partial_snapshot.clone());
    let partial_turns = vec![summary_turn_with("partial", 100, "partial-model", 20_000)];
    let partial_activity = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session,
            session: None,
            turns: &partial_turns,
            evidence: &[],
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        partial_catalog.as_ref(),
    );
    assert!(partial_activity.pnl.is_none());
    assert!(partial_activity.turns[0].pnl.is_none());

    // A known write price alone cannot value the saving: the follow-up read is paid.
    partial_snapshot.cache_creation_per_million_usd.insert(
        "partial-model".to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );
    partial_snapshot.cache_read_per_million_usd.clear();
    partial_catalog.install_snapshot(partial_snapshot);
    assert!(
        rates_from_catalog(
            partial_catalog.as_ref(),
            "partial-model",
            CacheTtl::Ttl5m,
            None,
        )
        .is_none()
    );
    let partial_batch = CacheKeepaliveActivityBatch::from_turns(partial_turns, Vec::new());
    let partial_summary = summary_for_items(
        partial_catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session),
        &partial_batch,
    )
    .expect("incomplete read pricing is tolerated");
    // No cycle has proven savings, so missing catalog prices do not hide the
    // header's zero known saving.
    assert_eq!(partial_summary.total_avoided, Some(0.0));
    assert_eq!(partial_summary.cost_saved, Some(0.0));

    let batch = CacheKeepaliveActivityBatch::from_turns(turns, Vec::new());
    let summary = summary_for_items(catalog.as_ref(), NOW_MS, &[session], &batch)
        .expect("unknown pricing is tolerated");
    assert_eq!(summary.renewing_now, 1);
    assert_eq!(summary.sessions_last_5m, 1);
    assert_eq!(summary.retained_successful_hits, 1);
    assert_eq!(summary.cost_saved, Some(0.0));
}

#[test]
fn pricing_preserves_persisted_spend() {
    let rates = rates(CACHE_CREATE_5M_MICROS_PER_MILLION);
    let named = derive_turn_pnl(
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: 20000,
            spent_micros: 18_001,
            followed_up: false,
            pending: true,
        },
        rates,
    );
    assert_eq!(named.spent_micros, 18_001);

    let tiny_turns = [
        derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 2,
                spent_micros: 7,
                followed_up: false,
                pending: false,
            },
            rates,
        ),
        derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 2,
                spent_micros: 0,
                followed_up: false,
                pending: false,
            },
            rates,
        ),
    ];
    assert_eq!(tiny_turns[0].spent_micros, 7);
    assert_eq!(tiny_turns[1].spent_micros, 0);
    assert_eq!(super::economics::sum_turn_pnl(&tiny_turns).spent_micros, 7);
    assert_eq!(
        derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 4,
                spent_micros: 99,
                followed_up: false,
                pending: false,
            },
            rates,
        )
        .spent_micros,
        99,
        "persisted spend remains authoritative rather than being recomputed from tokens"
    );
}

#[test]
fn catalog_absence_and_replacement_reprice_without_storage_change() {
    const NOW_MS: u64 = 1_730_000_100_000;
    let catalog = PriceCatalog::new_empty();
    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let turns = vec![summary_turn("same-stored-turn", 100)];
    let renewal = CacheKeepaliveEvidenceRecord {
        evidence_id: "catalog-renewal".to_owned(),
        cycle_id: Some(Uuid::from_u128(700)),
        evidence_kind: "renewal".to_owned(),
        request_start_ms: 100_000,
        prefix_fingerprint: None,
        prefix_hash: Some("catalog-prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::nil(),
        model: "claude-sonnet-4-5".to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(20_000),
        gross_prompt_tokens: None,
        cost_micros: Some(0),
        request_ref: None,
        event_ref: Some("same-stored-turn".to_owned()),
        session_key_hash: Some("session".to_owned()),
        cycle_anchor_ms: Some(0),
    };
    let follow_up = CacheKeepaliveEvidenceRecord {
        evidence_id: "catalog-followup".to_owned(),
        cycle_id: None,
        evidence_kind: "follow_up".to_owned(),
        request_start_ms: 320_000,
        event_ref: None,
        cycle_anchor_ms: None,
        ..renewal.clone()
    };
    let evidence = [renewal, follow_up];
    let before = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session,
            session: None,
            turns: &turns,
            evidence: &evidence,
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert!(before.pnl.is_none());
    let batch = CacheKeepaliveActivityBatch::from_turns(turns.clone(), evidence.to_vec());
    let before_summary = summary_for_items(
        catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session),
        &batch,
    )
    .expect("summary with unavailable saved-cycle pricing");
    assert_eq!(before_summary.total_avoided, None);
    assert_eq!(before_summary.cost_saved, None);

    install_priced_snapshot(catalog.as_ref(), "replacement");
    let after = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session,
            session: None,
            turns: &turns,
            evidence: &evidence,
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert_eq!(after.pnl.map(|pnl| pnl.net_micros), Some(69_000));
    assert_eq!(turns[0].source_ref_id, "same-stored-turn");
    assert_eq!(turns[0].cache_read_input_tokens, 20_000);
    let mut mixed_turns = turns.clone();
    let mut unknown = summary_turn("unknown-cycle", 90);
    unknown.cost_micros = Some(7_000);
    mixed_turns.push(unknown);
    let mixed_batch = CacheKeepaliveActivityBatch::from_turns(mixed_turns, evidence.to_vec());
    let mixed_summary = summary_for_items(
        catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session),
        &mixed_batch,
    )
    .expect("summary qualifies incomplete evidence without hiding known savings");
    assert_eq!(mixed_summary.evidence_status, "unknown");
    assert_eq!(mixed_summary.unknown_cycles, 1);
    assert_eq!(mixed_summary.total_spent, 0.007);
    assert_eq!(mixed_summary.total_avoided, Some(0.069));
    assert_eq!(mixed_summary.cost_saved, Some(0.062));
}

#[test]
fn pnl_format_rounding_does_not_change_micro_accounting() {
    let exact = [
        derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 1,
                spent_micros: 49,
                followed_up: false,
                pending: false,
            },
            CacheKeepalivePnlRates {
                avoided_micros_per_million: 0,
            },
        ),
        derive_turn_pnl(
            CacheKeepaliveTurnPnlInput {
                renewal_tokens: 1,
                spent_micros: 50,
                followed_up: false,
                pending: false,
            },
            CacheKeepalivePnlRates {
                avoided_micros_per_million: 0,
            },
        ),
    ];
    assert_eq!(exact[0].net_micros, -49);
    assert_eq!(exact[1].net_micros, -50);
    assert_eq!(format_net_pnl(exact[0].net_micros), "−$0.000");
    assert_eq!(format_net_pnl(exact[1].net_micros), "−$0.0001");
    assert_eq!(super::economics::sum_turn_pnl(&exact).net_micros, -99);
}

#[test]
fn pnl_saturates_then_dollar_converter_returns_invalid_input() {
    const NOW_MS: u64 = 1_730_000_100_000;
    let rates = CacheKeepalivePnlRates {
        avoided_micros_per_million: u64::MAX,
    };
    let saturated_turn = derive_turn_pnl(
        CacheKeepaliveTurnPnlInput {
            renewal_tokens: u64::MAX,
            spent_micros: i64::MAX,
            followed_up: false,
            pending: true,
        },
        rates,
    );
    assert_eq!(saturated_turn.spent_micros, i64::MAX);
    assert_eq!(saturated_turn.net_micros, -i64::MAX);
    assert_eq!(
        super::economics::sum_turn_pnl(&[saturated_turn, saturated_turn]).net_micros,
        i64::MIN
    );

    let catalog = PriceCatalog::new_empty();
    let mut models = HashMap::new();
    models.insert(
        "overflow-model".to_owned(),
        Pricing {
            native: None,
            model: "overflow-model".to_owned(),
            input_per_million_usd: UsdPerMillion::from_whole_usd(0),
            output_per_million_usd: UsdPerMillion::from_whole_usd(0),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: BTreeMap::new(),
        },
    );
    let mut cache_creation_per_million_usd = HashMap::new();
    cache_creation_per_million_usd.insert(
        "overflow-model".to_owned(),
        UsdPerMillion::from_micros_usd(u64::MAX),
    );
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(
        "overflow-model".to_owned(),
        UsdPerMillion::from_micros_usd(u64::MAX),
    );
    catalog.install_snapshot(CatalogSnapshot {
        payload_hash: "overflow".to_owned(),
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
    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let mut overflow_turn = summary_turn_with("overflow", 100, "overflow-model", u64::MAX);
    overflow_turn.cost_micros = Some(i64::MAX);
    let batch = CacheKeepaliveActivityBatch::from_turns(vec![overflow_turn], Vec::new());
    let error = summary_for_items(catalog.as_ref(), NOW_MS, &[session], &batch)
        .err()
        .expect("API dollar converter rejects the saturated amount");
    assert!(matches!(
        error,
        StorageError::InvalidInput { ref field, ref reason }
            if field == "cache_keepalive_pnl"
                && reason == "amount exceeds the API dollar range"
    ));
}

fn install_haiku_5_5_threshold_snapshot(catalog: &PriceCatalog) {
    const MODEL: &str = "claude-haiku-5-5";
    let mut models = HashMap::new();
    models.insert(
        MODEL.to_owned(),
        Pricing {
            native: None,
            model: MODEL.to_owned(),
            input_per_million_usd: UsdPerMillion::from_micros_usd(100_000),
            output_per_million_usd: UsdPerMillion::from_micros_usd(500_000),
            input_image_per_million_usd: None,
            output_image_per_million_usd: None,
            image_price_micros_usd: None,
            by_tier: BTreeMap::new(),
        },
    );
    let mut cache_creation_per_million_usd = HashMap::new();
    cache_creation_per_million_usd
        .insert(MODEL.to_owned(), UsdPerMillion::from_micros_usd(125_000));
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(MODEL.to_owned(), UsdPerMillion::from_micros_usd(10_000));
    let mut bands = BTreeMap::new();
    bands.insert(
        100_000,
        cc_lb_pricing::ThresholdBand {
            default: cc_lb_pricing::ThresholdRate {
                input_per_million_usd: Some(UsdPerMillion::from_micros_usd(500_000)),
                output_per_million_usd: Some(UsdPerMillion::from_micros_usd(2_500_000)),
                cache_creation_per_million_usd: Some(UsdPerMillion::from_micros_usd(625_000)),
                cache_read_per_million_usd: Some(UsdPerMillion::from_micros_usd(50_000)),
            },
            by_tier: BTreeMap::new(),
        },
    );
    let mut above_tokens_rates = HashMap::new();
    above_tokens_rates.insert(MODEL.to_owned(), bands);
    catalog.install_snapshot(CatalogSnapshot {
        payload_hash: "haiku-5-5-threshold".to_owned(),
        fetched_at_ms: 1,
        models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd,
        cache_read_per_million_usd,
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates,
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    });
}

#[test]
fn haiku_5_5_threshold_band_keepalive_savings_and_missing_count() {
    const NOW_MS: u64 = 1_730_000_100_000;
    const MODEL: &str = "claude-haiku-5-5";
    let catalog = PriceCatalog::new_empty();
    install_haiku_5_5_threshold_snapshot(catalog.as_ref());

    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl5m,
            Some(120_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 575_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl1h,
            Some(120_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 950_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl5m,
            Some(80_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 115_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl1h,
            Some(80_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 190_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(catalog.as_ref(), MODEL, CacheTtl::Ttl5m, None),
        None
    );
    assert_eq!(
        super::economics::rates_from_catalog(catalog.as_ref(), MODEL, CacheTtl::Ttl1h, None),
        None
    );

    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let mut turn = summary_turn_with("haiku-turn", 100, MODEL, 20_000);
    turn.cost_micros = Some(1_000);
    let turns = [turn];

    for (gross_prompt_tokens, expected_avoided, expected_net) in [
        (Some(120_000), Some(11_500_i64), Some(10_500_i64)),
        (Some(80_000), Some(2_300_i64), Some(1_300_i64)),
        (None, None, None),
    ] {
        let renewal = CacheKeepaliveEvidenceRecord {
            evidence_id: "haiku-renewal".to_owned(),
            cycle_id: Some(Uuid::from_u128(701)),
            evidence_kind: "renewal".to_owned(),
            request_start_ms: 100_000,
            prefix_fingerprint: None,
            prefix_hash: Some("haiku-prefix".to_owned()),
            prefix_policy_version: Some("policy".to_owned()),
            prefix_schema_version: Some("schema".to_owned()),
            principal_id: "principal".to_owned(),
            upstream_id: Uuid::nil(),
            model: MODEL.to_owned(),
            ttl: CacheTtl::Ttl5m,
            hit_miss: Some("hit".to_owned()),
            cache_read_input_tokens: Some(20_000),
            gross_prompt_tokens: None,
            cost_micros: Some(1_000),
            request_ref: None,
            event_ref: Some("haiku-turn".to_owned()),
            session_key_hash: Some("session".to_owned()),
            cycle_anchor_ms: Some(0),
        };
        let follow_up = CacheKeepaliveEvidenceRecord {
            evidence_id: "haiku-followup".to_owned(),
            cycle_id: None,
            evidence_kind: "follow_up".to_owned(),
            request_start_ms: 320_000,
            gross_prompt_tokens,
            event_ref: None,
            cycle_anchor_ms: None,
            ..renewal.clone()
        };
        let evidence = [renewal, follow_up];
        let activity = derive_activity_view(
            CacheKeepaliveActivitySource {
                item: &session,
                session: None,
                turns: &turns,
                evidence: &evidence,
                now_ms: NOW_MS,
                horizon_start_ms: None,
            },
            catalog.as_ref(),
        );
        assert_eq!(
            activity.turns[0].pnl.map(|pnl| pnl.net_micros),
            expected_net
        );
        if expected_net.is_none() {
            assert_eq!(activity.turns[0].pnl_display, "-");
        }
        assert_eq!(activity.gaps[0].avoided_micros, expected_avoided);
        assert_eq!(activity.total_avoided_micros, expected_avoided);
        assert_eq!(activity.pnl.map(|pnl| pnl.net_micros), expected_net);

        let batch = CacheKeepaliveActivityBatch::from_turns(turns.to_vec(), evidence.to_vec());
        let summary = summary_for_items(
            catalog.as_ref(),
            NOW_MS,
            std::slice::from_ref(&session),
            &batch,
        )
        .expect("haiku summary");
        assert_eq!(
            summary.total_avoided,
            expected_avoided.map(|micros| micros as f64 / 1_000_000.0)
        );
        assert_eq!(
            summary.cost_saved,
            expected_net.map(|micros| micros as f64 / 1_000_000.0)
        );
    }
}

#[test]
fn output_only_threshold_band_preserves_legacy_keepalive_savings() {
    const NOW_MS: u64 = 1_730_000_100_000;
    const MODEL: &str = "claude-sonnet-4-5";
    let catalog = PriceCatalog::new_empty();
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
    cache_creation_per_million_usd.insert(
        MODEL.to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(
        MODEL.to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_READ_MICROS_PER_MILLION),
    );
    let above_tokens_rates = HashMap::from([(
        MODEL.to_owned(),
        BTreeMap::from([(
            200_000,
            cc_lb_pricing::ThresholdBand {
                default: cc_lb_pricing::ThresholdRate {
                    input_per_million_usd: None,
                    output_per_million_usd: Some(UsdPerMillion::from_whole_usd(30)),
                    cache_creation_per_million_usd: None,
                    cache_read_per_million_usd: None,
                },
                by_tier: BTreeMap::new(),
            },
        )]),
    )]);
    catalog.install_snapshot(CatalogSnapshot {
        payload_hash: "output-only-band".to_owned(),
        fetched_at_ms: 1,
        models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd,
        cache_read_per_million_usd,
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates,
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    });

    assert_eq!(
        super::economics::rates_from_catalog(catalog.as_ref(), MODEL, CacheTtl::Ttl5m, None),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 3_450_000,
        })
    );

    let session = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let mut turn = summary_turn_with("output-only-turn", 100, MODEL, 20_000);
    turn.cost_micros = Some(1_000);
    let turns = [turn];
    let renewal = CacheKeepaliveEvidenceRecord {
        evidence_id: "output-only-renewal".to_owned(),
        cycle_id: Some(Uuid::from_u128(702)),
        evidence_kind: "renewal".to_owned(),
        request_start_ms: 100_000,
        prefix_fingerprint: None,
        prefix_hash: Some("output-only-prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::nil(),
        model: MODEL.to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(20_000),
        gross_prompt_tokens: None,
        cost_micros: Some(1_000),
        request_ref: None,
        event_ref: Some("output-only-turn".to_owned()),
        session_key_hash: Some("session".to_owned()),
        cycle_anchor_ms: Some(0),
    };
    let follow_up = CacheKeepaliveEvidenceRecord {
        evidence_id: "output-only-followup".to_owned(),
        cycle_id: None,
        evidence_kind: "follow_up".to_owned(),
        request_start_ms: 320_000,
        gross_prompt_tokens: None,
        event_ref: None,
        cycle_anchor_ms: None,
        ..renewal.clone()
    };
    let evidence = [renewal, follow_up];
    let activity = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session,
            session: None,
            turns: &turns,
            evidence: &evidence,
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert_eq!(
        activity.turns[0].pnl.map(|pnl| pnl.net_micros),
        Some(68_000)
    );
    assert_eq!(activity.gaps[0].avoided_micros, Some(69_000));
    assert_eq!(activity.total_avoided_micros, Some(69_000));
    assert_eq!(activity.pnl.map(|pnl| pnl.net_micros), Some(68_000));

    let batch = CacheKeepaliveActivityBatch::from_turns(turns.to_vec(), evidence.to_vec());
    let summary = summary_for_items(
        catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session),
        &batch,
    )
    .expect("output-only band keeps legacy follow-up savings");
    assert_eq!(summary.total_avoided, Some(0.069));
    assert_eq!(summary.cost_saved, Some(0.068));
}

#[test]
fn input_only_threshold_band_preserves_legacy_5m_keepalive_savings_and_gates_1h() {
    const NOW_MS: u64 = 1_730_000_100_000;
    const MODEL: &str = "claude-sonnet-4-5";
    let catalog = PriceCatalog::new_empty();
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
    cache_creation_per_million_usd.insert(
        MODEL.to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_CREATE_5M_MICROS_PER_MILLION),
    );
    let mut cache_read_per_million_usd = HashMap::new();
    cache_read_per_million_usd.insert(
        MODEL.to_owned(),
        UsdPerMillion::from_micros_usd(CACHE_READ_MICROS_PER_MILLION),
    );
    let above_tokens_rates = HashMap::from([(
        MODEL.to_owned(),
        BTreeMap::from([(
            200_000,
            cc_lb_pricing::ThresholdBand {
                default: cc_lb_pricing::ThresholdRate {
                    input_per_million_usd: Some(UsdPerMillion::from_whole_usd(6)),
                    output_per_million_usd: None,
                    cache_creation_per_million_usd: None,
                    cache_read_per_million_usd: None,
                },
                by_tier: BTreeMap::new(),
            },
        )]),
    )]);
    catalog.install_snapshot(CatalogSnapshot {
        payload_hash: "input-only-band".to_owned(),
        fetched_at_ms: 1,
        models,
        raw_json: Vec::new(),
        cache_creation_per_million_usd,
        cache_read_per_million_usd,
        cache_creation_per_million_usd_by_tier: HashMap::new(),
        cache_read_per_million_usd_by_tier: HashMap::new(),
        above_tokens_rates,
        openai_audio_rates: Default::default(),
        xai_model_metadata: HashMap::new(),
        status: CatalogStatus::Ok,
    });

    assert_eq!(
        super::economics::rates_from_catalog(catalog.as_ref(), MODEL, CacheTtl::Ttl5m, None),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 3_450_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl5m,
            Some(200_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 3_450_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl5m,
            Some(250_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 3_450_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(catalog.as_ref(), MODEL, CacheTtl::Ttl1h, None),
        None
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl1h,
            Some(200_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 5_700_000,
        })
    );
    assert_eq!(
        super::economics::rates_from_catalog(
            catalog.as_ref(),
            MODEL,
            CacheTtl::Ttl1h,
            Some(250_000)
        ),
        Some(CacheKeepalivePnlRates {
            avoided_micros_per_million: 11_700_000,
        })
    );

    let session_5m = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    let mut turn_5m = summary_turn_with("input-only-5m-turn", 100, MODEL, 20_000);
    turn_5m.cost_micros = Some(1_000);
    let turns_5m = [turn_5m];
    let renewal_5m = CacheKeepaliveEvidenceRecord {
        evidence_id: "input-only-5m-renewal".to_owned(),
        cycle_id: Some(Uuid::from_u128(703)),
        evidence_kind: "renewal".to_owned(),
        request_start_ms: 100_000,
        prefix_fingerprint: None,
        prefix_hash: Some("input-only-5m-prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::nil(),
        model: MODEL.to_owned(),
        ttl: CacheTtl::Ttl5m,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(20_000),
        gross_prompt_tokens: None,
        cost_micros: Some(1_000),
        request_ref: None,
        event_ref: Some("input-only-5m-turn".to_owned()),
        session_key_hash: Some("session".to_owned()),
        cycle_anchor_ms: Some(0),
    };
    let follow_up_5m = CacheKeepaliveEvidenceRecord {
        evidence_id: "input-only-5m-followup".to_owned(),
        cycle_id: None,
        evidence_kind: "follow_up".to_owned(),
        request_start_ms: 320_000,
        gross_prompt_tokens: None,
        event_ref: None,
        cycle_anchor_ms: None,
        ..renewal_5m.clone()
    };
    let evidence_5m = [renewal_5m, follow_up_5m];
    let activity_5m = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session_5m,
            session: None,
            turns: &turns_5m,
            evidence: &evidence_5m,
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert_eq!(
        activity_5m.turns[0].pnl.map(|pnl| pnl.net_micros),
        Some(68_000)
    );
    assert_eq!(activity_5m.gaps[0].avoided_micros, Some(69_000));
    assert_eq!(activity_5m.total_avoided_micros, Some(69_000));
    assert_eq!(activity_5m.pnl.map(|pnl| pnl.net_micros), Some(68_000));

    let batch_5m = CacheKeepaliveActivityBatch::from_turns(turns_5m.to_vec(), evidence_5m.to_vec());
    let summary_5m = summary_for_items(
        catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session_5m),
        &batch_5m,
    )
    .expect("input-only 5m summary preserves legacy savings");
    assert_eq!(summary_5m.total_avoided, Some(0.069));
    assert_eq!(summary_5m.cost_saved, Some(0.068));

    let mut session_1h = summary_item(CacheKeepaliveSessionEntrySource::Session, NOW_MS);
    session_1h.ttl = CacheTtl::Ttl1h;
    let mut turn_1h = summary_turn_with("input-only-1h-turn", 100, MODEL, 20_000);
    turn_1h.cost_micros = Some(1_000);
    let turns_1h = [turn_1h];
    let renewal_1h = CacheKeepaliveEvidenceRecord {
        evidence_id: "input-only-1h-renewal".to_owned(),
        cycle_id: Some(Uuid::from_u128(704)),
        evidence_kind: "renewal".to_owned(),
        request_start_ms: 100_000,
        prefix_fingerprint: None,
        prefix_hash: Some("input-only-1h-prefix".to_owned()),
        prefix_policy_version: Some("policy".to_owned()),
        prefix_schema_version: Some("schema".to_owned()),
        principal_id: "principal".to_owned(),
        upstream_id: Uuid::nil(),
        model: MODEL.to_owned(),
        ttl: CacheTtl::Ttl1h,
        hit_miss: Some("hit".to_owned()),
        cache_read_input_tokens: Some(20_000),
        gross_prompt_tokens: None,
        cost_micros: Some(1_000),
        request_ref: None,
        event_ref: Some("input-only-1h-turn".to_owned()),
        session_key_hash: Some("session".to_owned()),
        cycle_anchor_ms: Some(0),
    };
    let follow_up_1h = CacheKeepaliveEvidenceRecord {
        evidence_id: "input-only-1h-followup".to_owned(),
        cycle_id: None,
        evidence_kind: "follow_up".to_owned(),
        request_start_ms: 3_620_000,
        gross_prompt_tokens: None,
        event_ref: None,
        cycle_anchor_ms: None,
        ..renewal_1h.clone()
    };
    let evidence_1h = [renewal_1h, follow_up_1h];
    let activity_1h = derive_activity_view(
        CacheKeepaliveActivitySource {
            item: &session_1h,
            session: None,
            turns: &turns_1h,
            evidence: &evidence_1h,
            now_ms: NOW_MS,
            horizon_start_ms: None,
        },
        catalog.as_ref(),
    );
    assert_eq!(activity_1h.turns[0].pnl, None);
    assert_eq!(activity_1h.turns[0].pnl_display, "-");
    assert_eq!(activity_1h.gaps[0].avoided_micros, None);
    assert_eq!(activity_1h.total_avoided_micros, None);
    assert_eq!(activity_1h.pnl, None);

    let batch_1h = CacheKeepaliveActivityBatch::from_turns(turns_1h.to_vec(), evidence_1h.to_vec());
    let summary_1h = summary_for_items(
        catalog.as_ref(),
        NOW_MS,
        std::slice::from_ref(&session_1h),
        &batch_1h,
    )
    .expect("input-only 1h summary omits count-dependent legacy savings");
    assert_eq!(summary_1h.total_avoided, None);
    assert_eq!(summary_1h.cost_saved, None);
}
