use crate::config_admin_common;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use cc_lb_config::Config;
use cc_lb_storage_api::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, MetaStore, PluginChainEntryInput, PluginRegistryStore,
    PluginSlotKind, PrincipalCreate, PrincipalKind, PrincipalStore, WasmBlob,
    WasmRegistryEntryInput, sparse_order,
};
use config_admin_common::{TOKEN, app, authed_json, temp_storage, test_state};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

async fn registry_list_paginates() {
    let (_dir, storage) = temp_storage().await;
    seed_registry(&storage, 1, "plugin-page-a").await;
    let _second = seed_registry(&storage, 3, "plugin-page-b").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, headers, body) =
        request_json(app, "GET", "/admin/v1/plugins/registry?limit=1", None, None).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-total-count").unwrap(), "3");
    assert_eq!(body["entries"].as_array().unwrap().len(), 1);
}

async fn registry_list_exposes_builtin_subscription_preference() {
    let (_dir, storage) = temp_storage().await;
    let uploaded = seed_registry(&storage, 24, "plugin-metadata-null").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body) =
        request_json(app, "GET", "/admin/v1/plugins/registry", None, None).await;

    assert_eq!(status, StatusCode::OK);
    let subscription_preference = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string())
        .expect("builtin subscription-preference entry is listed");
    assert_eq!(subscription_preference["name"], "subscription-preference");
    assert_eq!(subscription_preference["kind"], "filter");
    assert!(
        subscription_preference
            .get("wire_version")
            .is_none_or(Value::is_null)
    );
    assert_eq!(subscription_preference["is_builtin"], true);
    assert_eq!(
        subscription_preference["supported_providers"],
        json!(["anthropic", "gemini", "muse", "openai", "xai"])
    );
    let uploaded_entry = body["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == uploaded.id.to_string())
        .expect("uploaded plugin entry is listed");
    assert!(uploaded_entry.get("metadata").is_none_or(Value::is_null));
}

async fn qualified_plugin_reports_supported_providers_without_legacy_warnings() {
    use cc_lb_plugin_wire::metadata::{HookMetadata, HookMode};
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "qualified-plugin-principal").await;
    let (registry, _) = storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [245; 32],
                bytes: vec![1],
                size_bytes: 1,
            },
            WasmRegistryEntryInput {
                name: "anthropic-only-filter".to_owned(),
                version: Some("1".to_owned()),
                original_filename: "anthropic-only-filter.wasm".to_owned(),
                label: None,
                uploaded_at_unix_secs: 1,
                uploaded_by_admin_id: Uuid::nil(),
                description: "anthropic filter".to_owned(),
                usage: "test".to_owned(),
                hook_metadata: std::collections::BTreeMap::from([(
                    "filter_anthropic".to_owned(),
                    HookMetadata {
                        wire_version: 3,
                        description: "anthropic filter".to_owned(),
                        usage: "test".to_owned(),
                        mode: HookMode::Active,
                    },
                )]),
                supported_slots: vec![PluginSlotKind::Router],
            },
        )
        .await
        .expect("registry");
    let chain_entry = seed_chain(&storage, principal_id, registry.id, 2000).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));
    let uri = format!("/admin/v1/principals/{principal_id}/plugin-chain?slot=router");
    let (status, _, body) = request_json(app.clone(), "GET", &uri, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("warnings").is_none());
    assert!(
        body["entries"]
            .as_array()
            .expect("chain")
            .iter()
            .any(|entry| entry["id"] == chain_entry.id.to_string())
    );
    let (status, _, registry_list) =
        request_json(app, "GET", "/admin/v1/plugins/registry", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let registry_view = registry_list["entries"]
        .as_array()
        .expect("registry list")
        .iter()
        .find(|item| item["id"] == registry.id.to_string())
        .expect("uploaded registry entry");
    assert_eq!(registry_view["supported_providers"], json!(["anthropic"]));
}

async fn builtin_registry_update_and_delete_return_409() {
    let (_dir, storage) = temp_storage().await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (patch_status, _, patch_body) = request_json(
        app.clone(),
        "PATCH",
        &format!("/admin/v1/plugins/registry/{BUILTIN_SUBSCRIPTION_PREFERENCE_ID}"),
        Some(json!({ "label": "nope" })),
        Some("W/\"0\""),
    )
    .await;
    let (delete_status, _, delete_body) = request_json(
        app,
        "DELETE",
        &format!("/admin/v1/plugins/registry/{BUILTIN_SUBSCRIPTION_PREFERENCE_ID}"),
        None,
        Some("W/\"0\""),
    )
    .await;

    assert_eq!(patch_status, StatusCode::CONFLICT);
    assert_eq!(patch_body["error"], "builtin_plugin_immutable");
    assert_eq!(delete_status, StatusCode::CONFLICT);
    assert_eq!(delete_body["error"], "builtin_plugin_immutable");
}

async fn registry_get_returns_etag_with_revision() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 3, "plugin-get").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, headers, body) = request_json(
        app,
        "GET",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        None,
        None,
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("etag").unwrap(), "W/\"0\"");
    assert_eq!(body["revision"], 0);
}

async fn registry_patch_label_with_if_match_bumps_revision() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 4, "plugin-label").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, headers, body) = request_json(
        app,
        "PATCH",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        Some(json!({ "label": "Production" })),
        Some("W/\"0\""),
    )
    .await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("etag").unwrap(), "W/\"1\"");
    assert_eq!(body["label"], "Production");
    assert_eq!(body["revision"], 1);
}

async fn registry_patch_label_stale_if_match_returns_409() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 5, "plugin-label-stale").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body) = request_json(
        app,
        "PATCH",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        Some(json!({ "label": "Stale" })),
        Some("W/\"99\""),
    )
    .await;

    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(body, json!({ "error": "stale_revision", "current": 0 }));
}

async fn registry_delete_when_unreferenced_deletes_blob_and_cache_file() {
    let (dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 6, "plugin-delete-registry").await;
    let data_dir = dir.path().join("data");
    let cache_dir = data_dir.join("plugins/wasm/cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    let cache_path = cache_dir.join(format!("{}.wasm", hex_sha256(entry.sha256)));
    std::fs::write(&cache_path, b"cached wasm").unwrap();
    let mut config = Config::default();
    config.runtime.data_dir = Some(data_dir);
    let app = app(test_state(config, Some(storage.clone())));

    let (status, _, _) = request_bytes(
        app,
        "DELETE",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        None,
        Some("W/\"0\""),
    )
    .await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        storage
            .get_blob_bytes(entry.sha256)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!cache_path.exists());
}

async fn registry_delete_cascade_blocks_when_chain_references_it() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-cascade").await;
    let entry = seed_registry(&storage, 7, "plugin-cascade").await;
    let chain_entry = seed_chain(&storage, principal_id, entry.id, sparse_order::STEP).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    let (status, _, body) = request_json(
        app.clone(),
        "DELETE",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        None,
        Some("W/\"0\""),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "plugin_registry_referenced");
    assert_eq!(body["id"], chain_entry.id.to_string());
    let (status, _, gc) = request_json(app, "POST", "/admin/v1/plugins/wasm/gc", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gc["removed"], json!([]));
    assert!(
        storage
            .get_blob_bytes(entry.sha256)
            .await
            .unwrap()
            .is_some()
    );
}

async fn registry_references_endpoint_lists_chain_and_cascade_delete_removes_it() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-reference-preview").await;
    let entry = seed_registry(&storage, 37, "plugin-reference-preview").await;
    let chain_entry = seed_chain(&storage, principal_id, entry.id, sparse_order::STEP).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    let (status, _, preview) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/plugins/registry/{}/references", entry.id),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "body={preview}");
    assert_eq!(preview["refcount"], 1);
    assert_eq!(preview["references"].as_array().unwrap().len(), 1);
    assert_eq!(
        preview["references"][0]["chain_entry_id"],
        chain_entry.id.to_string()
    );

    let fingerprint = preview["reference_fingerprint"]
        .as_str()
        .expect("fingerprint string");
    let legacy_uri = format!("/admin/v1/plugins/registry/{}?cascade=references", entry.id);
    let (status, _, rejected) = request_json_with_reference_fingerprint(
        app.clone(),
        "DELETE",
        &legacy_uri,
        Some("W/\"0\""),
        fingerprint,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={rejected}");
    assert!(
        storage
            .get_registry_entry_by_id(entry.id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        storage
            .list_chain_for_principal(principal_id, PluginSlotKind::Router)
            .await
            .unwrap()
            .iter()
            .any(|entry| entry.id == chain_entry.id)
    );
    let uri = format!(
        "/admin/v1/plugins/registry/{}/delete-with-references",
        entry.id
    );
    let (status, _, missing) = request_json(app.clone(), "POST", &uri, None, Some("W/\"0\"")).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "body={missing}");
    assert_eq!(missing["error"], "reference_fingerprint_required");
    let (status, _, deleted) =
        request_json_with_reference_fingerprint(app, "POST", &uri, Some("W/\"0\""), fingerprint)
            .await;

    assert_eq!(status, StatusCode::OK, "body={deleted}");
    assert!(
        storage
            .get_registry_entry_by_id(entry.id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(deleted["deleted"]["id"], entry.id.to_string());
    assert_eq!(deleted["removed_references"].as_array().unwrap().len(), 1);
    assert!(
        storage
            .list_chain_for_principal(principal_id, PluginSlotKind::Router)
            .await
            .unwrap()
            .iter()
            .all(|chain| chain.wasm_registry_id != entry.id)
    );
    assert!(
        storage
            .get_blob_bytes(entry.sha256)
            .await
            .unwrap()
            .is_none()
    );
}

async fn registry_cascade_delete_rejects_stale_reference_fingerprint() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-stale-fingerprint").await;
    let entry = seed_registry(&storage, 38, "plugin-stale-fingerprint").await;
    seed_chain(&storage, principal_id, entry.id, sparse_order::STEP).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    let (status, _, body) = request_json_with_reference_fingerprint(
        app,
        "POST",
        &format!(
            "/admin/v1/plugins/registry/{}/delete-with-references",
            entry.id
        ),
        Some("W/\"0\""),
        "0000000000000000000000000000000000000000000000000000000000000000",
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "body={body}");
    assert_eq!(body["error"], "references_changed");
    assert!(
        storage
            .list_chain_for_principal(principal_id, PluginSlotKind::Router)
            .await
            .unwrap()
            .iter()
            .any(|chain| chain.wasm_registry_id == entry.id)
    );
    assert!(
        storage
            .get_blob_bytes(entry.sha256)
            .await
            .unwrap()
            .is_some()
    );
}

async fn registry_delete_stale_if_match_returns_412_with_current_revision() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 14, "plugin-delete-stale").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body) = request_json(
        app,
        "DELETE",
        &format!("/admin/v1/plugins/registry/{}", entry.id),
        None,
        Some("W/\"99\""),
    )
    .await;

    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(body, json!({ "error": "stale_revision", "current": 0 }));
}

async fn chain_insert_position_last_uses_next_after() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-last").await;
    let entry =
        seed_registry_with_slots(&storage, 8, "plugin-last", vec![PluginSlotKind::Router]).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (_, _, first, _) = authed_json(
        app.clone(),
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({ "slot": "router", "wasm_registry_id": entry.id })),
    )
    .await;
    let (_, _, second, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({ "slot": "router", "wasm_registry_id": entry.id, "position": "last" })),
    )
    .await;

    assert_eq!(first["order"], sparse_order::STEP);
    assert_eq!(second["order"], sparse_order::STEP * 2);
}

async fn chain_insert_position_before_uses_sparse_between() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-before").await;
    let entry = seed_registry(&storage, 9, "plugin-before").await;
    let first = seed_chain(&storage, principal_id, entry.id, 1000).await;
    let second = seed_chain(&storage, principal_id, entry.id, 2000).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (_, _, inserted, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({
            "slot": "router",
            "wasm_registry_id": entry.id,
            "position": { "before": second.id }
        })),
    )
    .await;

    assert_eq!(first.order, 1000);
    assert_eq!(inserted["order"], 1500);
}

async fn chain_insert_position_before_seeded_builtin_uses_sparse_order() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-before-seeded-builtin").await;
    let entry = seed_registry(&storage, 79, "plugin-before-seeded-builtin").await;
    let builtin = storage
        .list_chain_for_principal(principal_id, PluginSlotKind::Router)
        .await
        .unwrap()
        .into_iter()
        .find(|chain| chain.wasm_registry_id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
        .unwrap();
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, inserted, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({
            "slot": "router",
            "wasm_registry_id": entry.id,
            "position": { "before": builtin.id }
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(inserted["order"], -sparse_order::STEP);
}

async fn chain_insert_position_first_uses_min_minus_step() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-first").await;
    let entry = seed_registry(&storage, 10, "plugin-first").await;
    seed_chain(&storage, principal_id, entry.id, 2000).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (_, _, inserted, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({
            "slot": "router",
            "wasm_registry_id": entry.id,
            "position": "first"
        })),
    )
    .await;

    assert_eq!(inserted["order"], -sparse_order::STEP);
}

async fn chain_insert_accepts_builtin_subscription_preference_registry_id() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-builtin-subscription-preference").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app.clone(),
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({
            "slot": "router",
            "wasm_registry_id": BUILTIN_SUBSCRIPTION_PREFERENCE_ID
        })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(body["slot"], "router");
    assert_eq!(
        body["wasm_registry_id"],
        BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string()
    );
    assert!(body.get("wire_version").is_none_or(Value::is_null));

    let (status, _, chain, _) = authed_json(
        app,
        "GET",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain?slot=router"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entries = chain["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| entry["id"] == body["id"]
        && entry["wasm_registry_id"] == BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string()));
}

async fn plugin_chain_rejects_non_canonical_slot_names() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-slot-aliases").await;
    let app = app(test_state(Config::default(), Some(storage)));

    for slot in ["Router", "filter", "observe", "sign", "build_signer"] {
        let (status, _, _) = request_bytes(
            app.clone(),
            "GET",
            &format!("/admin/v1/principals/{principal_id}/plugin-chain?slot={slot}"),
            None,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "slot={slot}");
    }
}

async fn chain_insert_unknown_principal_returns_400() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 19, "plugin-unknown-principal").await;
    let unknown_principal = Uuid::new_v4();
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{unknown_principal}/plugin-chain"),
        Some(json!({ "slot": "router", "wasm_registry_id": entry.id })),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unknown_principal");
    assert_eq!(body["id"], unknown_principal.to_string());
}

#[tokio::test]
async fn chain_insert_unknown_plugin_returns_404() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-unknown-plugin").await;
    let app = app(test_state(Config::default(), Some(storage)));

    for slot in ["router", "shape"] {
        let (status, _, body, _) = authed_json(
            app.clone(),
            "POST",
            &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
            Some(json!({ "slot": slot, "wasm_registry_id": Uuid::new_v4() })),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{slot}: {body}");
        assert_eq!(body, json!({ "error": "unknown_registry_entry" }), "{slot}");
    }
}

/// Drops the plugin's `shape` slot after the handler read it and before the
/// attachment reaches the registry row, then returns the attachment's answer.
async fn attach_shape_while_its_slot_is_dropped(
    default_chain: bool,
) -> Option<(StatusCode, Value, usize)> {
    let Ok(url) = std::env::var("CI_POSTGRES_URL") else {
        eprintln!("skip: CI_POSTGRES_URL is required to interleave the transactions");
        return None;
    };
    let isolated = crate::pg_template_helper::IsolatedPg::create_templated(&url)
        .await
        .expect("create isolated postgres database");
    let pool = isolated.pool(4).await.expect("isolated pool");
    let storage = Arc::new(cc_lb_storage_postgres::PostgresStorage::new(
        pool,
        Arc::new(cc_lb_clock::SystemClock),
    ));
    let scenario_storage = storage.clone();
    let outcome = tokio::spawn(async move {
        let storage = scenario_storage;
        storage.initialize().await.expect("initialize");
        crate::admin_test_common::seed_default_admin_policy(storage.as_ref(), 1_800_000_000).await;
        let principal_id = seed_principal_in(storage.as_ref(), "racing-principal").await;
        let plugin = seed_registry_in(storage.as_ref(), 62, "racing-plugin", vec![PluginSlotKind::Router, PluginSlotKind::Shape]).await;
        let mut state = test_state(Config::default(), None);
        state.storage = Some(storage.clone());

        let mut replacement = storage.pool().begin().await.unwrap();
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *replacement)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE wasm_registry_v2 SET supported_slots = ARRAY['router'], revision = revision + 1 WHERE id = $1",
        )
        .bind(plugin.id)
        .execute(&mut *replacement)
        .await
        .unwrap();

        let uri = if default_chain {
            "/admin/v1/plugins/default-chains".to_owned()
        } else {
            format!("/admin/v1/principals/{principal_id}/plugin-chain")
        };
        let attach = tokio::spawn(async move {
            request_json(
                app(state),
                "POST",
                &uri,
                Some(json!({ "slot": "shape", "wasm_registry_id": plugin.id })),
                None,
            )
            .await
        });
        // The guard only ends a hang; the lock graph is the signal.
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(storage.pool())
            .await
            .unwrap()
            {
                assert!(!attach.is_finished(), "the attachment must wait for the row");
            }
        })
        .await
        .expect("the attachment reaches the locked row");
        replacement.commit().await.unwrap();

        let (status, _, body) = attach.await.unwrap();
        let stored = if default_chain {
            storage
                .list_default_principal_chain(PluginSlotKind::Shape)
                .await
                .unwrap()
                .len()
        } else {
            storage
                .list_chain_for_principal(principal_id, PluginSlotKind::Shape)
                .await
                .unwrap()
                .len()
        };
        (status, body, stored)
    })
    .await;
    storage.pool().close().await;
    isolated
        .drop()
        .await
        .expect("drop isolated postgres database");
    Some(outcome.unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic())))
}

#[tokio::test]
async fn chain_insert_racing_a_slot_removal_is_refused_postgres() {
    let Some((status, body, stored)) = attach_shape_while_its_slot_is_dropped(false).await else {
        return;
    };
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({ "error": "unsupported_slot", "slot": "shape" })
    );
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn default_chain_insert_racing_a_slot_removal_is_refused_postgres() {
    let Some((status, body, stored)) = attach_shape_while_its_slot_is_dropped(true).await else {
        return;
    };
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({ "error": "unsupported_slot", "slot": "shape" })
    );
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn default_chain_bodies_reject_unknown_fields() {
    let (_dir, storage) = temp_storage().await;
    let plugin = seed_registry(&storage, 60, "strict-default-chain").await;
    let mut before = Vec::new();
    for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
        before.push(storage.list_default_principal_chain(slot).await.unwrap());
    }
    let app = app(test_state(Config::default(), Some(storage.clone())));

    for (method, uri, body) in [
        (
            "POST",
            "/admin/v1/plugins/default-chains",
            json!({ "slot": "router", "wasm_registry_id": plugin.id, "configs": { "a": 1 } }),
        ),
        (
            "PUT",
            "/admin/v1/plugins/default-chains/shape",
            json!({ "wasm_registry_id": plugin.id, "configs": { "a": 1 } }),
        ),
    ] {
        let (status, _, value) = request_json(app.clone(), method, uri, Some(body), None).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{method}: {value}"
        );
        assert_eq!(value["error"], "validation_failed", "{method}: {value}");
    }

    let mut after = Vec::new();
    for slot in [PluginSlotKind::Router, PluginSlotKind::Shape] {
        after.push(storage.list_default_principal_chain(slot).await.unwrap());
    }
    assert_eq!(after, before);
}

/// Asserts a `422 validation_failed` answer and the field it names.
fn assert_refused(status: StatusCode, response: &Value, field: Option<&str>, request: &str) {
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{request}: {response}"
    );
    assert_eq!(
        response["error"], "validation_failed",
        "{request}: {response}"
    );
    assert_eq!(response["field"], json!(field), "{request}: {response}");
}

async fn audit_len(storage: &cc_lb_storage_sqlite::SqliteStorage) -> usize {
    use cc_lb_storage_api::{AuditQueryScope, AuditStore};
    storage
        .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 100, true)
        .await
        .unwrap()
        .len()
}

#[tokio::test]
async fn principal_chain_bodies_reject_unknown_fields() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "strict-chain").await;
    let plugin = seed_registry(&storage, 61, "strict-principal-chain").await;
    let first = seed_chain(&storage, principal_id, plugin.id, 1000).await;
    let second = seed_chain(&storage, principal_id, plugin.id, 2000).await;
    let chains = async || {
        (
            storage
                .list_chain_for_principal(principal_id, PluginSlotKind::Router)
                .await
                .unwrap(),
            storage
                .list_default_principal_chain(PluginSlotKind::Router)
                .await
                .unwrap(),
        )
    };
    let before = chains().await;
    let audited = audit_len(&storage).await;
    let default_entry = before.1[0].clone();
    let app = app(test_state(Config::default(), Some(storage.clone())));

    let insert = format!("/admin/v1/principals/{principal_id}/plugin-chain");
    let entry =
        |id: Uuid, revision: u64| json!({ "id": id, "order": 10, "expected_revision": revision });
    let with = |mut body: Value, field: &str| {
        body[field] = json!(1);
        body
    };
    let mut requests = vec![
        (
            insert.clone(),
            json!({ "slot": "router", "wasm_registry_id": plugin.id, "configs": { "a": 1 } }),
            Some("configs"),
        ),
        // Which of the two decides the order is not defined.
        (
            insert.clone(),
            json!({
                "slot": "router",
                "wasm_registry_id": plugin.id,
                "position": { "before": first.id, "after": second.id },
            }),
            None,
        ),
    ];
    for (uri, entry) in [
        (
            format!("{insert}/reorder"),
            entry(second.id, second.revision),
        ),
        (
            "/admin/v1/plugins/default-chains/reorder".to_owned(),
            entry(default_entry.id, default_entry.revision),
        ),
    ] {
        requests.push((
            uri.clone(),
            with(json!({ "entries": [entry.clone()] }), "slot"),
            Some("slot"),
        ));
        requests.push((
            uri,
            json!({ "entries": [with(entry, "weight")] }),
            Some("weight"),
        ));
    }
    for (uri, body, field) in requests {
        let request = format!("{uri} {body}");
        let (status, _, response) = request_json(app.clone(), "POST", &uri, Some(body), None).await;
        assert_refused(status, &response, field, &request);
    }
    assert_eq!(chains().await, before);
    assert_eq!(audit_len(&storage).await, audited);
}

#[tokio::test]
async fn registry_patch_refuses_unknown_fields() {
    let (_dir, storage) = temp_storage().await;
    let entry = seed_registry(&storage, 62, "strict-registry").await;
    let app = app(test_state(Config::default(), Some(storage.clone())));
    let uri = format!("/admin/v1/plugins/registry/{}", entry.id);
    let patch = async |body: Value, if_match: Option<&str>| {
        let (status, _, response) =
            request_json(app.clone(), "PATCH", &uri, Some(body), if_match).await;
        (status, response)
    };
    let (status, body) = patch(json!({ "label": "kept" }), Some("W/\"0\"")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, before) = request_json(app.clone(), "GET", &uri, None, None).await;
    let audited = audit_len(&storage).await;

    for (body, field) in [
        // Without `label` nothing would be left to write but an empty label.
        (json!({}), "label"),
        (json!({ "lable": "x" }), "lable"),
        (json!({ "name": before["name"] }), "label"),
        (json!({ "label": "new", "lable": null }), "lable"),
        (json!({ "label": "new", "name": "other" }), "name"),
        (json!({ "label": "new", "is_builtin": true }), "is_builtin"),
        (json!({ "label": "new", "size_bytes": 1 }), "size_bytes"),
    ] {
        let request = body.to_string();
        let (status, response) = patch(body, Some("W/\"1\"")).await;
        assert_refused(status, &response, Some(field), &request);
    }
    let (status, response) = patch(json!({ "lable": "x" }), None).await;
    assert_refused(status, &response, Some("lable"), "without If-Match");

    // A stale revision keeps its own answer.
    let changed = json!({ "label": "new", "name": "other" });
    let (status, body) = patch(changed.clone(), Some("W/\"0\"")).await;
    assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{body}");
    assert_eq!(body, json!({ "error": "stale_revision", "current": 1 }));
    let (status, body) = patch(changed, None).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{body}");

    let (_, _, after) = request_json(app.clone(), "GET", &uri, None, None).await;
    assert_eq!(after, before);
    assert_eq!(audit_len(&storage).await, audited);

    let (status, cleared) = patch(json!({ "label": null }), Some("W/\"1\"")).await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["label"], Value::Null);
}

#[tokio::test]
async fn registry_patch_accepts_the_body_of_a_get() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "registry-round-trip").await;
    let entry = seed_registry(&storage, 63, "round-trip-registry").await;
    let app = app(test_state(Config::default(), Some(storage.clone())));
    let uri = format!("/admin/v1/plugins/registry/{}", entry.id);
    let patch = async |body: Value, revision: u64| {
        let etag = format!("W/\"{revision}\"");
        let (status, _, response) =
            request_json(app.clone(), "PATCH", &uri, Some(body), Some(&etag)).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        response
    };
    patch(json!({ "label": "kept" }), 0).await;
    let (_, _, read) = request_json(app.clone(), "GET", &uri, None, None).await;
    assert_eq!(patch(read.clone(), 1).await["label"], "kept");

    // An attachment changes `refcount` without a new revision.
    let (_, _, read) = request_json(app.clone(), "GET", &uri, None, None).await;
    seed_chain(&storage, principal_id, entry.id, 1000).await;
    let attached = patch(read, 2).await;
    assert_eq!(attached["label"], "kept");
    assert_eq!(attached["refcount"], 1);

    // Another cc-lb version may compute these three differently for the same row.
    let mut other_version = attached.clone();
    other_version["supported_providers"] = json!(["later"]);
    other_version["provider_hooks"] = json!({ "later": ["filter"] });
    other_version["provider_hook_credential_kinds"] = json!({ "later": { "filter": ["later"] } });
    other_version["label"] = json!("changed");
    let changed = patch(other_version, 3).await;
    assert_eq!(changed["label"], "changed");
    assert_eq!(
        changed["supported_providers"],
        attached["supported_providers"]
    );
}

async fn chain_insert_rejects_plugin_not_advertising_target_slot() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-unsupported-slot").await;
    let shape_only = seed_registry_with_slots(
        &storage,
        77,
        "shape-only-plugin",
        vec![PluginSlotKind::Shape],
    )
    .await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({ "slot": "router", "wasm_registry_id": shape_only.id })),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unsupported_slot");
    assert_eq!(body["plugin_name"], "shape-only-plugin");
    assert_eq!(body["slot"], "router");
}

async fn chain_insert_rejects_builtin_subscription_preference_in_shape_slot() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-builtin-shape").await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app.clone(),
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({
            "slot": "shape",
            "wasm_registry_id": BUILTIN_SUBSCRIPTION_PREFERENCE_ID
        })),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "unsupported_slot");
    assert_eq!(body["plugin_name"], "subscription-preference");
    assert_eq!(body["slot"], "shape");

    let (status, _, chain, _) = authed_json(
        app,
        "GET",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain?slot=shape"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(chain["entries"].as_array().unwrap().is_empty());
}

async fn insert_chain_duplicate_router_returns_201_and_lists_both_entries() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-router-singleton").await;
    let entry = seed_registry(&storage, 22, "plugin-router-singleton").await;
    let first = seed_chain_with_slot(
        &storage,
        principal_id,
        PluginSlotKind::Router,
        entry.id,
        sparse_order::STEP,
    )
    .await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app.clone(),
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({ "slot": "router", "wasm_registry_id": entry.id, "position": "last" })),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    let second_id = body["id"].as_str().unwrap().to_owned();
    assert_ne!(second_id, first.id.to_string());
    assert_eq!(body["slot"], "router");
    assert_eq!(body["order"], sparse_order::STEP * 2);

    let (status, _, chain, _) = authed_json(
        app,
        "GET",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain?slot=router"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let entries = chain["entries"].as_array().unwrap();
    let matching_entries: Vec<_> = entries
        .iter()
        .filter(|chain| chain["wasm_registry_id"] == entry.id.to_string())
        .collect();
    assert_eq!(matching_entries.len(), 2);
    let first_id = first.id.to_string();
    assert!(
        matching_entries
            .iter()
            .any(|chain| chain["id"].as_str() == Some(first_id.as_str()))
    );
    assert!(
        matching_entries
            .iter()
            .any(|chain| chain["id"].as_str() == Some(second_id.as_str()))
    );
}

async fn insert_chain_duplicate_shape_returns_409_slot_singleton() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-shape-singleton").await;
    let entry = seed_registry(&storage, 23, "plugin-shape-singleton").await;
    let first = seed_chain_with_slot(
        &storage,
        principal_id,
        PluginSlotKind::Shape,
        entry.id,
        sparse_order::STEP,
    )
    .await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain"),
        Some(json!({ "slot": "shape", "wasm_registry_id": entry.id, "position": "last" })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "slot_singleton");
    assert_eq!(body["existing_entry_id"], first.id.to_string());
}

async fn chain_delete_forwards_if_match_to_storage_and_returns_204() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-delete-chain").await;
    let entry = seed_registry(&storage, 15, "plugin-delete-chain").await;
    let chain = seed_chain(&storage, principal_id, entry.id, 1000).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    let (status, headers, bytes) = request_bytes(
        app,
        "DELETE",
        &format!("/admin/v1/plugin-chain-entries/{}", chain.id),
        None,
        Some("W/\"0\""),
    )
    .await;

    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(headers.get("etag").is_none());
    assert!(bytes.is_empty());
    assert!(
        storage
            .list_chain_for_principal(principal_id, PluginSlotKind::Router)
            .await
            .unwrap()
            .iter()
            .all(|entry| entry.id != chain.id)
    );
}

async fn chain_delete_stale_if_match_returns_412_with_current_revision() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-delete-stale").await;
    let entry = seed_registry(&storage, 16, "plugin-delete-stale").await;
    let chain = seed_chain(&storage, principal_id, entry.id, 1000).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body) = request_json(
        app,
        "DELETE",
        &format!("/admin/v1/plugin-chain-entries/{}", chain.id),
        None,
        Some("W/\"99\""),
    )
    .await;

    assert_eq!(status, StatusCode::PRECONDITION_FAILED);
    assert_eq!(body, json!({ "error": "stale_revision", "current": 0 }));
}

async fn chain_delete_malformed_if_match_returns_400() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-delete-malformed").await;
    let entry = seed_registry(&storage, 17, "plugin-delete-malformed").await;
    let chain = seed_chain(&storage, principal_id, entry.id, 1000).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body) = request_json(
        app,
        "DELETE",
        &format!("/admin/v1/plugin-chain-entries/{}", chain.id),
        None,
        Some("not-a-revision"),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "invalid_if_match");
}

async fn chain_reorder_then_needs_rebalance_returns_409() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-reorder").await;
    let entry = seed_registry(&storage, 12, "plugin-reorder").await;
    let first = seed_chain(&storage, principal_id, entry.id, 1000).await;
    let second = seed_chain(&storage, principal_id, entry.id, 2000).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain/reorder"),
        Some(json!({ "entries": [
            { "id": first.id, "order": 1000, "expected_revision": first.revision },
            { "id": second.id, "order": 1001, "expected_revision": second.revision }
        ] })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "needs_rebalance");
}

async fn reorder_invalid_order_after_stage_returns_409() {
    let (_dir, storage) = temp_storage().await;
    let principal_id = seed_principal(&storage, "principal-reorder-invalid-order").await;
    let entry = seed_registry(&storage, 21, "plugin-reorder-invalid-order").await;
    let first = seed_chain(&storage, principal_id, entry.id, 100).await;
    let second = seed_chain(&storage, principal_id, entry.id, 200).await;
    seed_chain(&storage, principal_id, entry.id, 300).await;
    let app = app(test_state(Config::default(), Some(storage)));

    let (status, _, body, _) = authed_json(
        app,
        "POST",
        &format!("/admin/v1/principals/{principal_id}/plugin-chain/reorder"),
        Some(json!({ "entries": [
            { "id": first.id, "order": 100, "expected_revision": first.revision },
            { "id": second.id, "order": 299, "expected_revision": second.revision }
        ] })),
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "invalid_order");
}

async fn request_json(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> (StatusCode, HeaderMap, Value) {
    let (status, headers, bytes) = request_bytes(app, method, uri, body, if_match).await;
    let json = serde_json::from_slice(&bytes).unwrap();
    (status, headers, json)
}

async fn request_json_with_reference_fingerprint(
    app: axum::Router,
    method: &str,
    uri: &str,
    if_match: Option<&str>,
    reference_fingerprint: &str,
) -> (StatusCode, HeaderMap, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {TOKEN}"))
        .header("X-Reference-Fingerprint", reference_fingerprint);
    if let Some(if_match) = if_match {
        builder = builder.header("If-Match", if_match);
    }
    let response = app
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap();
    (status, headers, json)
}

async fn request_bytes(
    app: axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    if_match: Option<&str>,
) -> (StatusCode, HeaderMap, bytes::Bytes) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {TOKEN}"));
    if let Some(if_match) = if_match {
        builder = builder.header("If-Match", if_match);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&value).unwrap())
        }
        None => Body::empty(),
    };
    let response = app.oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, bytes)
}

async fn seed_principal(storage: &cc_lb_storage_sqlite::SqliteStorage, name: &str) -> Uuid {
    seed_principal_in(storage, name).await
}

async fn seed_principal_in(storage: &dyn PrincipalStore, name: &str) -> Uuid {
    storage
        .create(
            PrincipalCreate {
                name: name.to_owned(),
                kind: PrincipalKind::Machine,
                allowed_models: Vec::new(),
                allowed_upstreams: Vec::new(),
                default_limits: Vec::new(),
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            1_800_000_000,
        )
        .await
        .unwrap()
        .id
}

async fn seed_registry_with_slots(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    seed: u8,
    name: &str,
    slots: Vec<PluginSlotKind>,
) -> cc_lb_storage_api::WasmRegistryEntry {
    seed_registry_in(storage, seed, name, slots).await
}

async fn seed_registry_in(
    storage: &dyn PluginRegistryStore,
    seed: u8,
    name: &str,
    slots: Vec<PluginSlotKind>,
) -> cc_lb_storage_api::WasmRegistryEntry {
    let (entry, _) = storage
        .persist_wasm_upload(
            WasmBlob {
                sha256: [seed; 32],
                bytes: vec![seed; seed as usize],
                size_bytes: seed as u64,
            },
            WasmRegistryEntryInput {
                name: name.to_owned(),
                version: None,
                original_filename: format!("{name}.wasm"),
                label: None,
                uploaded_at_unix_secs: 1_800_000_000,
                uploaded_by_admin_id: Uuid::new_v4(),
                description: format!("{name} description"),
                usage: "test fixture".to_owned(),
                hook_metadata: Default::default(),
                supported_slots: slots,
            },
        )
        .await
        .unwrap();
    entry
}

async fn seed_registry(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    seed: u8,
    name: &str,
) -> cc_lb_storage_api::WasmRegistryEntry {
    seed_registry_with_slots(
        storage,
        seed,
        name,
        vec![PluginSlotKind::Router, PluginSlotKind::Shape],
    )
    .await
}

async fn seed_chain(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    principal_id: Uuid,
    wasm_registry_id: Uuid,
    order: i64,
) -> cc_lb_storage_api::PluginChainEntry {
    seed_chain_with_slot(
        storage,
        principal_id,
        PluginSlotKind::Router,
        wasm_registry_id,
        order,
    )
    .await
}

async fn seed_chain_with_slot(
    storage: &cc_lb_storage_sqlite::SqliteStorage,
    principal_id: Uuid,
    slot: PluginSlotKind,
    wasm_registry_id: Uuid,
    order: i64,
) -> cc_lb_storage_api::PluginChainEntry {
    storage
        .insert_chain_entry(PluginChainEntryInput {
            principal_id,
            slot,
            order,
            wasm_registry_id,
            config: json!({}),
        })
        .await
        .unwrap()
}

fn hex_sha256(sha256: [u8; 32]) -> String {
    sha256.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test]
async fn v1_plugins_suite_part_1() {
    registry_list_paginates().await;
    registry_list_exposes_builtin_subscription_preference().await;
    qualified_plugin_reports_supported_providers_without_legacy_warnings().await;
    builtin_registry_update_and_delete_return_409().await;
    registry_get_returns_etag_with_revision().await;
    registry_patch_label_with_if_match_bumps_revision().await;
    registry_patch_label_stale_if_match_returns_409().await;
    registry_delete_when_unreferenced_deletes_blob_and_cache_file().await;
}

#[tokio::test]
async fn v1_plugins_suite_part_2() {
    registry_delete_cascade_blocks_when_chain_references_it().await;
    registry_references_endpoint_lists_chain_and_cascade_delete_removes_it().await;
    registry_cascade_delete_rejects_stale_reference_fingerprint().await;
    registry_delete_stale_if_match_returns_412_with_current_revision().await;
    chain_insert_position_last_uses_next_after().await;
    chain_insert_position_before_uses_sparse_between().await;
    chain_insert_position_before_seeded_builtin_uses_sparse_order().await;
    chain_insert_position_first_uses_min_minus_step().await;
}

#[tokio::test]
async fn v1_plugins_suite_part_3() {
    chain_insert_accepts_builtin_subscription_preference_registry_id().await;
    plugin_chain_rejects_non_canonical_slot_names().await;
    chain_insert_unknown_principal_returns_400().await;
    chain_insert_rejects_plugin_not_advertising_target_slot().await;
    chain_insert_rejects_builtin_subscription_preference_in_shape_slot().await;
    insert_chain_duplicate_router_returns_201_and_lists_both_entries().await;
    insert_chain_duplicate_shape_returns_409_slot_singleton().await;
}

#[tokio::test]
async fn v1_plugins_suite_part_4() {
    chain_delete_forwards_if_match_to_storage_and_returns_204().await;
    chain_delete_stale_if_match_returns_412_with_current_revision().await;
    chain_delete_malformed_if_match_returns_400().await;
    chain_reorder_then_needs_rebalance_returns_409().await;
    reorder_invalid_order_after_stage_returns_409().await;
}

async fn default_chains_crud_reorder_and_principal_inheritance() {
    let (_dir, storage) = temp_storage().await;
    let router_only = seed_registry_with_slots(
        &storage,
        191,
        "default-router-only",
        vec![PluginSlotKind::Router],
    )
    .await;
    let shape_only = seed_registry_with_slots(
        &storage,
        192,
        "default-shape-only",
        vec![PluginSlotKind::Shape],
    )
    .await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    // Initial seeded router default is subscription-preference.
    let (status, _, initial_router) = request_json(
        app.clone(),
        "GET",
        "/admin/v1/plugins/default-chains?slot=router",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let initial_entries = initial_router["entries"].as_array().unwrap();
    assert_eq!(initial_entries.len(), 1);
    assert_eq!(
        initial_entries[0]["wasm_registry_id"],
        BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string()
    );
    let builtin_entry_id = initial_entries[0]["id"].as_str().unwrap().to_owned();
    let builtin_revision = initial_entries[0]["revision"].as_u64().unwrap();

    // Unsupported slot fails with 400 unsupported_slot.
    let (bad_slot_status, _, bad_slot_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "shape",
            "wasm_registry_id": router_only.id,
        })),
        None,
    )
    .await;
    assert_eq!(bad_slot_status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_slot_body["error"], "unsupported_slot");

    // Add router plugin with custom config and reorder ahead of builtin.
    let (add_router_status, headers, added_router) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": router_only.id,
            "config": { "prefer": "eu" },
            "position": "last",
        })),
        None,
    )
    .await;
    assert_eq!(add_router_status, StatusCode::CREATED);
    assert_eq!(headers.get("etag").unwrap(), "W/\"0\"");
    let added_router_id = added_router["id"].as_str().unwrap().to_owned();

    let (get_status, get_headers, got_entry) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/plugins/default-chain-entries/{added_router_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(get_status, StatusCode::OK);
    assert_eq!(get_headers.get("etag").unwrap(), "W/\"0\"");
    assert_eq!(got_entry["config"], json!({ "prefer": "eu" }));

    let (reorder_status, _, reordered) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains/reorder",
        Some(json!({
            "entries": [
                { "id": added_router_id, "order": 100, "expected_revision": 0 },
                { "id": builtin_entry_id, "order": 200, "expected_revision": builtin_revision }
            ]
        })),
        None,
    )
    .await;
    assert_eq!(reorder_status, StatusCode::OK);
    let reordered_entries = reordered["entries"].as_array().unwrap();
    assert_eq!(
        reordered_entries[0]["wasm_registry_id"],
        router_only.id.to_string()
    );
    assert_eq!(
        reordered_entries[1]["wasm_registry_id"],
        BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string()
    );

    // Add shape plugin and verify second shape plugin returns 409 slot_singleton.
    let (add_shape_status, _, added_shape) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "shape",
            "wasm_registry_id": shape_only.id,
            "config": { "strict": true },
        })),
        None,
    )
    .await;
    assert_eq!(add_shape_status, StatusCode::CREATED);
    let (dup_shape_status, _, dup_shape_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "shape",
            "wasm_registry_id": shape_only.id,
        })),
        None,
    )
    .await;
    assert_eq!(dup_shape_status, StatusCode::CONFLICT);
    assert_eq!(dup_shape_body["error"], "slot_singleton");
    assert_eq!(dup_shape_body["existing_entry_id"], added_shape["id"]);

    // Manual POST /admin/v1/principals copies updated default chains in exact order.
    let (create_principal_status, _, created_principal) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/principals",
        Some(json!({
            "name": "inherits-defaults",
            "kind": "human"
        })),
        None,
    )
    .await;
    assert_eq!(create_principal_status, StatusCode::CREATED);
    let pid = created_principal["id"].as_str().unwrap();

    let (p_router_status, _, p_router) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/principals/{pid}/plugin-chain?slot=router"),
        None,
        None,
    )
    .await;
    assert_eq!(p_router_status, StatusCode::OK);
    let p_router_entries = p_router["entries"].as_array().unwrap();
    assert_eq!(p_router_entries.len(), 2);
    assert_eq!(
        p_router_entries[0]["wasm_registry_id"],
        router_only.id.to_string()
    );
    assert_eq!(p_router_entries[0]["config"], json!({ "prefer": "eu" }));
    assert_eq!(
        p_router_entries[1]["wasm_registry_id"],
        BUILTIN_SUBSCRIPTION_PREFERENCE_ID.to_string()
    );

    let (p_shape_status, _, p_shape) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/principals/{pid}/plugin-chain?slot=shape"),
        None,
        None,
    )
    .await;
    assert_eq!(p_shape_status, StatusCode::OK);
    let p_shape_entries = p_shape["entries"].as_array().unwrap();
    assert_eq!(p_shape_entries.len(), 1);
    assert_eq!(
        p_shape_entries[0]["wasm_registry_id"],
        shape_only.id.to_string()
    );
    assert_eq!(p_shape_entries[0]["config"], json!({ "strict": true }));

    // Registry references endpoint exposes default_principal_plugin_chain and blocks normal DELETE.
    let (refs_status, _, refs_body) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/plugins/registry/{}/references", shape_only.id),
        None,
        None,
    )
    .await;
    assert_eq!(refs_status, StatusCode::OK);
    assert!(refs_body["references"].as_array().unwrap().iter().any(|r| {
        r["kind"] == "default_principal_plugin_chain"
            && r["chain_entry_id"] == added_shape["id"]
            && r["slot"] == "shape"
    }));
    let (del_blocked_status, _, del_blocked_body) = request_json(
        app.clone(),
        "DELETE",
        &format!("/admin/v1/plugins/registry/{}", shape_only.id),
        None,
        Some("W/\"0\""),
    )
    .await;
    assert_eq!(del_blocked_status, StatusCode::CONFLICT);
    assert_eq!(del_blocked_body["error"], "plugin_registry_referenced");

    // Delete all default router entries and confirm a newly created principal starts with zero router plugins.
    for entry in reordered_entries {
        let entry_id = entry["id"].as_str().unwrap();
        let entry_rev = entry["revision"].as_u64().unwrap();
        let (del_status, _, _) = request_bytes(
            app.clone(),
            "DELETE",
            &format!("/admin/v1/plugins/default-chain-entries/{entry_id}"),
            None,
            Some(&format!("W/\"{entry_rev}\"")),
        )
        .await;
        assert_eq!(del_status, StatusCode::NO_CONTENT);
    }
    let (create_empty_status, _, empty_principal) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/principals",
        Some(json!({
            "name": "empty-router-defaults",
            "kind": "human"
        })),
        None,
    )
    .await;
    assert_eq!(create_empty_status, StatusCode::CREATED);
    let empty_pid = empty_principal["id"].as_str().unwrap();
    let (empty_chain_status, _, empty_chain) = request_json(
        app.clone(),
        "GET",
        &format!("/admin/v1/principals/{empty_pid}/plugin-chain?slot=router"),
        None,
        None,
    )
    .await;
    assert_eq!(empty_chain_status, StatusCode::OK);
    assert!(empty_chain["entries"].as_array().unwrap().is_empty());

    // Previously created principal keeps its 2 router entries unchanged.
    let (prev_status, _, prev_chain) = request_json(
        app,
        "GET",
        &format!("/admin/v1/principals/{pid}/plugin-chain?slot=router"),
        None,
        None,
    )
    .await;
    assert_eq!(prev_status, StatusCode::OK);
    assert_eq!(prev_chain["entries"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn v1_plugins_suite_part_5_default_chains() {
    default_chains_crud_reorder_and_principal_inheritance().await;
    default_chains_atomic_shape_replace_bounds_and_concurrency().await;
}

async fn default_chains_atomic_shape_replace_bounds_and_concurrency() {
    let (_dir, storage) = temp_storage().await;
    let router_a =
        seed_registry_with_slots(&storage, 193, "router-a", vec![PluginSlotKind::Router]).await;
    let router_b =
        seed_registry_with_slots(&storage, 194, "router-b", vec![PluginSlotKind::Router]).await;
    let shape_a =
        seed_registry_with_slots(&storage, 195, "shape-a", vec![PluginSlotKind::Shape]).await;
    let shape_b =
        seed_registry_with_slots(&storage, 196, "shape-b", vec![PluginSlotKind::Shape]).await;
    let app = app(test_state(Config::default(), Some(storage.clone())));

    // 1. Atomic PUT /admin/v1/plugins/default-chains/shape: set, replace, stale check, clear.
    let (set_status, _, set_body) = request_json(
        app.clone(),
        "PUT",
        "/admin/v1/plugins/default-chains/shape",
        Some(json!({
            "expected_entry_id": null,
            "expected_revision": null,
            "wasm_registry_id": shape_a.id
        })),
        None,
    )
    .await;
    assert_eq!(set_status, StatusCode::OK);
    let shape_entry_a = &set_body["entry"];
    assert_eq!(shape_entry_a["wasm_registry_id"], shape_a.id.to_string());

    let (stale_status, _, _) = request_json(
        app.clone(),
        "PUT",
        "/admin/v1/plugins/default-chains/shape",
        Some(json!({
            "expected_entry_id": shape_entry_a["id"],
            "expected_revision": 999,
            "wasm_registry_id": shape_b.id
        })),
        None,
    )
    .await;
    assert_eq!(stale_status, StatusCode::PRECONDITION_FAILED);

    let (replace_status, _, replace_body) = request_json(
        app.clone(),
        "PUT",
        "/admin/v1/plugins/default-chains/shape",
        Some(json!({
            "expected_entry_id": shape_entry_a["id"],
            "expected_revision": shape_entry_a["revision"],
            "wasm_registry_id": shape_b.id
        })),
        None,
    )
    .await;
    assert_eq!(replace_status, StatusCode::OK);
    let shape_entry_b = &replace_body["entry"];
    assert_eq!(shape_entry_b["wasm_registry_id"], shape_b.id.to_string());

    let (clear_status, _, clear_body) = request_json(
        app.clone(),
        "PUT",
        "/admin/v1/plugins/default-chains/shape",
        Some(json!({
            "expected_entry_id": shape_entry_b["id"],
            "expected_revision": shape_entry_b["revision"],
            "wasm_registry_id": null
        })),
        None,
    )
    .await;
    assert_eq!(clear_status, StatusCode::OK);
    assert!(clear_body["entry"].is_null());

    // 2. Checked order arithmetic on singleton near i64::MAX / i64::MIN returns needs_rebalance.
    let initial_router = storage
        .list_default_principal_chain(PluginSlotKind::Router)
        .await
        .unwrap();
    assert_eq!(initial_router.len(), 1);
    let singleton = &initial_router[0];

    let (max_reorder_status, _, max_reordered) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains/reorder",
        Some(json!({
            "entries": [{
                "id": singleton.id,
                "order": i64::MAX,
                "expected_revision": singleton.revision
            }]
        })),
        None,
    )
    .await;
    assert_eq!(max_reorder_status, StatusCode::OK);
    let singleton_max_rev = max_reordered["entries"][0]["revision"].as_u64().unwrap();

    let (overflow_last_status, _, overflow_last_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": router_a.id,
            "position": "last"
        })),
        None,
    )
    .await;
    assert_eq!(overflow_last_status, StatusCode::CONFLICT);
    assert_eq!(overflow_last_body["error"], "needs_rebalance");

    let (min_reorder_status, _, _) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains/reorder",
        Some(json!({
            "entries": [{
                "id": singleton.id,
                "order": i64::MIN,
                "expected_revision": singleton_max_rev
            }]
        })),
        None,
    )
    .await;
    assert_eq!(min_reorder_status, StatusCode::OK);

    let (underflow_first_status, _, underflow_first_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": router_a.id,
            "position": "first"
        })),
        None,
    )
    .await;
    assert_eq!(underflow_first_status, StatusCode::CONFLICT);
    assert_eq!(underflow_first_body["error"], "needs_rebalance");

    // 3. Concurrent appends assign distinct monotonic orders without tying.
    let current_rev = storage
        .list_default_principal_chain(PluginSlotKind::Router)
        .await
        .unwrap()[0]
        .revision;
    let (reset_status, _, _) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains/reorder",
        Some(json!({
            "entries": [{
                "id": singleton.id,
                "order": 0,
                "expected_revision": current_rev
            }]
        })),
        None,
    )
    .await;
    assert_eq!(reset_status, StatusCode::OK);

    let ((s1, _, b1), (s2, _, b2)) = tokio::join!(
        request_json(
            app.clone(),
            "POST",
            "/admin/v1/plugins/default-chains",
            Some(json!({
                "slot": "router",
                "wasm_registry_id": router_a.id,
                "position": "last"
            })),
            None,
        ),
        request_json(
            app.clone(),
            "POST",
            "/admin/v1/plugins/default-chains",
            Some(json!({
                "slot": "router",
                "wasm_registry_id": router_b.id,
                "position": "last"
            })),
            None,
        ),
    );
    assert_eq!(s1, StatusCode::CREATED);
    assert_eq!(s2, StatusCode::CREATED);
    assert_ne!(b1["order"], b2["order"]);

    // 4. PUT /default-chains/shape requires explicit wasm_registry_id (missing field -> 400).
    let (missing_field_status, _, missing_field_body) = request_json(
        app.clone(),
        "PUT",
        "/admin/v1/plugins/default-chains/shape",
        Some(json!({
            "expected_entry_id": null,
            "expected_revision": null
        })),
        None,
    )
    .await;
    assert_eq!(missing_field_status, StatusCode::BAD_REQUEST);
    assert_eq!(missing_field_body["error"], "missing_wasm_registry_id");

    // 5. Enforces MAX_ROUTER_CHAIN_DEPTH = 16 non-builtin filters while still keeping builtin.
    let existing_router = storage
        .list_default_principal_chain(PluginSlotKind::Router)
        .await
        .unwrap();
    let current_non_builtin = existing_router
        .iter()
        .filter(|e| e.wasm_registry_id != BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
        .count();
    let max_depth = cc_lb_storage_api::MAX_ROUTER_CHAIN_DEPTH;
    for idx in current_non_builtin..max_depth {
        let plugin = seed_registry_with_slots(
            &storage,
            210 + idx as u8,
            &format!("router-cap-{idx}"),
            vec![PluginSlotKind::Router],
        )
        .await;
        let (st, _, _) = request_json(
            app.clone(),
            "POST",
            "/admin/v1/plugins/default-chains",
            Some(json!({
                "slot": "router",
                "wasm_registry_id": plugin.id,
                "position": "last"
            })),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::CREATED);
    }
    let (overflow_status, _, overflow_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": router_a.id,
            "position": "last"
        })),
        None,
    )
    .await;
    assert_eq!(overflow_status, StatusCode::CONFLICT);
    assert_eq!(overflow_body["error"], "router_chain_depth_exceeded");
    assert_eq!(overflow_body["max_depth"], max_depth);

    // 6. Rejects adding a second builtin subscription-preference entry to default router chain.
    let existing_builtin = existing_router
        .iter()
        .find(|e| e.wasm_registry_id == BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
        .expect("builtin subscription-preference seeded in default router chain");
    let (dup_builtin_status, _, dup_builtin_body) = request_json(
        app.clone(),
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": BUILTIN_SUBSCRIPTION_PREFERENCE_ID,
            "position": "last"
        })),
        None,
    )
    .await;
    assert_eq!(dup_builtin_status, StatusCode::CONFLICT);
    assert_eq!(dup_builtin_body["error"], "duplicate_builtin_entry");
    assert_eq!(
        dup_builtin_body["existing_entry_id"],
        existing_builtin.id.to_string()
    );

    // 7. Rejects unknown registry ID on POST /default-chains with 404 unknown_registry_entry.
    let (missing_reg_status, _, missing_reg_body) = request_json(
        app,
        "POST",
        "/admin/v1/plugins/default-chains",
        Some(json!({
            "slot": "router",
            "wasm_registry_id": Uuid::new_v4(),
            "position": "last"
        })),
        None,
    )
    .await;
    assert_eq!(missing_reg_status, StatusCode::NOT_FOUND);
    assert_eq!(missing_reg_body["error"], "unknown_registry_entry");
}
