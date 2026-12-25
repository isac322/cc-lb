//! Admin mutations make COMMIT their final await: the returned record is read
//! inside the mutation's transaction, and principal change notifications are
//! queued inside it too. A record decode or notification failure therefore
//! rolls the mutation back instead of leaving a committed change plus an error.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use cc_lb_aead::EncryptedOAuthTokens;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::{
    MetaStore, OAuthTokensCreate, OrganizationMetadataRecord, OrganizationMetadataStore,
    PlanTierStore, PluginRegistryStore, PrincipalCreate, PrincipalKind, PrincipalStore,
    PrincipalUpdate, StorageError, TierResolutionSource, UpstreamCreate, UpstreamKind,
    UpstreamPlanTierRecord, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore,
    UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore, UpstreamUpdate,
    UpstreamWarmupDialectPlugin,
};
use cc_lb_storage_postgres::PostgresStorage;
use sqlx::postgres::{PgConnectOptions, PgListener, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use url::Url;
use uuid::Uuid;

const PRINCIPAL_CHANNEL: &str = "cclb_principal_changed";

#[test]
fn codex_catalog_commit_notifies_reader_without_document() {
    let Some(url) = get_postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async {
            use cc_lb_storage_api::AnthropicCompatibilityKvStore as _;

            let fixture = Fixture::create(&url).await?;
            let storage = PostgresStorage::new(
                fixture.pool.clone(),
                std::sync::Arc::new(cc_lb_clock::SystemClock),
            );
            storage.initialize().await?;
            let mut reader = PgListener::connect_with(&fixture.pool).await?;
            let channel = "cclb_codex_model_catalog_changed";
            reader.listen(channel).await?;
            let id = Uuid::new_v4();
            let key = format!("codex_model_catalog_v1:{id}");
            let document = r#"{"models":[{"slug":"catalog-only-model"}]}"#;
            storage
                .put_compatibility_kv_value(&key, document, 100, None)
                .await?;
            sqlx::query("SELECT pg_notify($1, 'sentinel')")
                .bind(channel)
                .execute(&fixture.pool)
                .await?;
            let notice = tokio::time::timeout(Duration::from_secs(2), reader.recv()).await??;
            let body = storage.get_compatibility_kv(&key).await?;
            let sentinel = if notice.payload() == id.to_string() {
                tokio::time::timeout(Duration::from_secs(2), reader.recv())
                    .await??
                    .payload()
                    .to_owned()
            } else {
                notice.payload().to_owned()
            };
            drop(reader);
            fixture.drop().await?;
            ensure!(
                notice.payload() == id.to_string(),
                "catalog commit emitted no UUID-only invalidation"
            );
            ensure!(
                sentinel == "sentinel",
                "catalog commit emitted extra notifications"
            );
            ensure!(body.is_some_and(|record| record.value == document));
            Ok::<_, anyhow::Error>(())
        })
        .expect("catalog commit notification");
}

#[test]
fn codex_catalog_fenced_commit_and_legacy_recovery() {
    let Some(url) = get_postgres_url() else {
        eprintln!("skip: CI_POSTGRES_URL not set");
        return;
    };
    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async {
            let fixture = Fixture::create(&url).await?;
            let result = codex_catalog_fenced_roundtrip(&fixture).await;
            fixture.drop().await?;
            result
        })
        .expect("fenced catalog roundtrip");
}

async fn codex_catalog_fenced_roundtrip(fixture: &Fixture) -> Result<()> {
    use cc_lb_storage_api::{
        AnthropicCompatibilityKvStore as _, ChangeChannel, CodexCatalogWrite,
        codex_model_catalog_meta_key,
    };

    let clock = std::sync::Arc::new(cc_lb_clock::SystemClock);
    let writer = PostgresStorage::new(fixture.pool.clone(), clock.clone());
    writer.initialize().await?;
    let read_pool = fixture.fresh_pool().await?;
    let reader = PostgresStorage::new(read_pool.clone(), clock.clone());
    let mut listener = PgListener::connect_with(&fixture.pool).await?;
    let channel = ChangeChannel::CodexModelCatalog.postgres_channel();
    listener.listen(channel).await?;
    ensure!(ChangeChannel::from_postgres_channel("other") == None);

    let first = UpstreamStore::create(
        &writer,
        UpstreamCreate {
            kind: UpstreamKind::OpenaiOauth,
            ..oauth_upstream("catalog-first")
        },
    )
    .await?;
    let second = UpstreamStore::create(
        &writer,
        UpstreamCreate {
            kind: UpstreamKind::OpenaiOauth,
            ..oauth_upstream("catalog-second")
        },
    )
    .await?;
    let endpoint = "https://chatgpt.com/backend-api/codex";
    let key = codex_model_catalog_meta_key(first.id);
    let epoch_key = format!("openai_limit_reset_epoch:{}", first.id);
    let original = serde_json::json!({"account_id":"one","base_url":endpoint,"models":["a"],"observed_at_unix_millis":100000}).to_string();
    let same_second = serde_json::json!({"account_id":"one","base_url":endpoint,"models":["b"],"observed_at_unix_millis":100030}).to_string();
    let legacy = serde_json::json!({
        "account_id": "\tone\n\u{a0}",
        "base_url": format!("\u{2003}{endpoint}/\r\n"),
        "models": ["c"],
    })
    .to_string();
    let write = CodexCatalogWrite {
        upstream: &first,
        reset_epoch_key: &epoch_key,
        reset_epoch: None,
        account_id: Some("one"),
        source_url: endpoint,
        observed_at_unix_millis: 100_000,
        value: &original,
    };
    // Pin snapshot xmin below both committed catalog tuple XIDs. The
    // unrelated transaction never touches the catalog and must not cause
    // replicas to reload unchanged bodies.
    let mut unrelated = fixture.pool.begin().await?;
    sqlx::query("INSERT INTO meta (key, value) VALUES ('catalog-test-unrelated', 'pending')")
        .execute(&mut *unrelated)
        .await?;
    ensure!(writer.put_codex_catalog(&write).await?);
    let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
    ensure!(notice.payload() == first.id.to_string());

    let second_key = codex_model_catalog_meta_key(second.id);
    writer
        .put_compatibility_kv_value(&second_key, "other", 100, None)
        .await?;
    let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
    ensure!(notice.payload() == second.id.to_string());
    let initial = reader
        .read_codex_catalog_changes(&[(first.id, None), (second.id, None)])
        .await?;
    ensure!(initial.len() == 2);
    let first_initial = initial
        .iter()
        .find(|change| change.upstream_id == first.id)
        .context("first slot")?;
    ensure!(first_initial.value.as_deref() == Some(original.as_str()));
    let known: Vec<_> = initial
        .iter()
        .map(|change| (change.upstream_id, change.revision.clone()))
        .collect();
    ensure!(reader.read_codex_catalog_changes(&known).await?.is_empty());

    let (tag, full_xid) = first_initial
        .revision
        .as_deref()
        .and_then(|revision| revision.split_once('@'))
        .context("PG revision")?;
    // Simulate a cached tuple with the same physical identity from the
    // previous XID epoch. It must not pass as unchanged across wrap.
    let (full_xid, _) = full_xid.split_once('@').context("full tuple xid")?;
    let previous_epoch = full_xid.parse::<i64>()? - (1_i64 << 32);
    let possible_reuse = format!("{tag}@{previous_epoch}@settled");
    ensure!(
        reader
            .read_codex_catalog_changes(&[(first.id, Some(possible_reuse))])
            .await?
            .len()
            == 1
    );

    ensure!(reader.read_codex_catalog_changes(&known).await?.is_empty());
    unrelated.rollback().await?;
    ensure!(reader.read_codex_catalog_changes(&known).await?.is_empty());

    ensure!(!writer.put_codex_catalog(&write).await?);
    ensure!(
        writer
            .put_codex_catalog(&CodexCatalogWrite {
                observed_at_unix_millis: 100_030,
                value: &same_second,
                ..write
            })
            .await?
    );
    let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
    ensure!(notice.payload() == first.id.to_string());
    ensure!(!writer.put_codex_catalog(&write).await?);
    let updated = reader.read_codex_catalog_changes(&known).await?;
    let [updated] = updated.as_slice() else {
        anyhow::bail!("one same-second live change");
    };
    ensure!(updated.value.as_deref() == Some(same_second.as_str()));
    let mut known = known;
    known
        .iter_mut()
        .filter(|(id, _)| *id == first.id)
        .for_each(|(_, revision)| revision.clone_from(&updated.revision));

    // A legacy binary updates the value in place at the same epoch second,
    // with no notification or new side metadata.
    sqlx::query("UPDATE anthropic_compatibility_kv_v1 SET value = $1 WHERE key = $2")
        .bind(&legacy)
        .bind(&key)
        .execute(&fixture.pool)
        .await?;
    let changed = reader.read_codex_catalog_changes(&known).await?;
    let [changed] = changed.as_slice() else {
        anyhow::bail!("must read only the changed slot");
    };
    ensure!(changed.upstream_id == first.id && changed.value.as_deref() == Some(legacy.as_str()));
    ensure!(
        reader
            .read_codex_catalog_changes(&[(first.id, changed.revision.clone())])
            .await?
            .is_empty()
    );
    ensure!(
        !writer
            .put_codex_catalog(&CodexCatalogWrite {
                observed_at_unix_millis: 99_999,
                ..write
            })
            .await?,
        "legacy whitespace does not create a different account or endpoint fence"
    );
    ensure!(
        writer
            .get_compatibility_kv(&key)
            .await?
            .is_some_and(|row| row.value == legacy),
        "the rejected observation leaves the committed legacy catalog unchanged"
    );

    execute(
        &fixture.pool,
        "CREATE FUNCTION pg_notify(text, text) RETURNS void LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'notify unavailable'; END $$",
    )
    .await?;
    let failing_pool = fixture.fresh_pool().await?;
    let failing_writer = PostgresStorage::new(failing_pool.clone(), clock);
    let failed = failing_writer
        .put_codex_catalog(&CodexCatalogWrite {
            observed_at_unix_millis: 101_000,
            ..write
        })
        .await;
    failing_pool.close().await;
    execute(&fixture.pool, "DROP FUNCTION pg_notify(text, text)").await?;
    ensure!(failed.is_err());
    ensure!(
        reader
            .read_codex_catalog_changes(&[(first.id, changed.revision.clone())])
            .await?
            .is_empty()
    );

    let epoch = Uuid::new_v4();
    writer
        .put_meta_value(&epoch_key, &epoch.to_string())
        .await?;
    ensure!(
        !writer
            .put_codex_catalog(&CodexCatalogWrite {
                observed_at_unix_millis: 101_000,
                ..write
            })
            .await?
    );
    let updated = UpstreamStore::update(
        &writer,
        first.id,
        first.revision,
        UpstreamUpdate {
            base_url: Some(Some(Url::parse("https://catalog.example.test/")?)),
            ..Default::default()
        },
    )
    .await?;
    ensure!(
        !writer
            .put_codex_catalog(&CodexCatalogWrite {
                observed_at_unix_millis: 101_000,
                reset_epoch: Some(epoch),
                ..write
            })
            .await?
    );
    let rotated = UpstreamStore::store_oauth_tokens(
        &writer,
        first.id,
        updated.revision,
        tokens(b"after"),
        false,
    )
    .await?;
    ensure!(
        !writer
            .put_codex_catalog(&CodexCatalogWrite {
                upstream: &updated,
                observed_at_unix_millis: 101_000,
                reset_epoch: Some(epoch),
                ..write
            })
            .await?
    );
    let rotated_endpoint = "https://catalog.example.test/";
    let replacement = serde_json::json!({
        "account_id": "two", "base_url": rotated_endpoint, "models": ["new-fence"],
        "observed_at_unix_millis": 99_999,
    })
    .to_string();
    let replacement = CodexCatalogWrite {
        upstream: &rotated,
        reset_epoch: Some(epoch),
        account_id: Some("two"),
        source_url: rotated_endpoint,
        observed_at_unix_millis: 99_999,
        value: &replacement,
        ..write
    };
    ensure!(writer.put_codex_catalog(&replacement).await?);
    let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
    ensure!(notice.payload() == first.id.to_string());
    let changed = reader
        .read_codex_catalog_changes(&[(first.id, changed.revision.clone())])
        .await?;
    let [changed] = changed.as_slice() else {
        anyhow::bail!("one account replacement");
    };
    ensure!(changed.value.as_deref() == Some(replacement.value));
    UpstreamStore::soft_delete(&writer, first.id, rotated.revision).await?;
    ensure!(
        !writer
            .put_codex_catalog(&CodexCatalogWrite {
                observed_at_unix_millis: 101_000,
                ..replacement
            })
            .await?
    );
    ensure!(
        reader
            .read_codex_catalog_changes(&[(first.id, changed.revision.clone())])
            .await?
            .is_empty()
    );

    sqlx::query("DELETE FROM anthropic_compatibility_kv_v1 WHERE key = $1")
        .bind(&key)
        .execute(&fixture.pool)
        .await?;
    let removed = reader
        .read_codex_catalog_changes(&[(first.id, changed.revision.clone())])
        .await?;
    ensure!(
        matches!(removed.as_slice(), [slot] if slot.upstream_id == first.id && slot.revision.is_none() && slot.value.is_none())
    );

    sqlx::query("SELECT pg_notify($1, 'sentinel')")
        .bind(channel)
        .execute(&fixture.pool)
        .await?;
    let notice = tokio::time::timeout(Duration::from_secs(2), listener.recv()).await??;
    ensure!(
        notice.payload() == "sentinel",
        "aborted or legacy write emitted an invalidation"
    );
    read_pool.close().await;
    Ok(())
}

fn get_postgres_url() -> Option<String> {
    std::env::var("CI_POSTGRES_URL").ok()
}

#[test]
fn admin_mutation_commit_boundary() {
    let url = match get_postgres_url() {
        Some(url) => url,
        None => {
            eprintln!("skip: CI_POSTGRES_URL not set");
            return;
        }
    };

    tokio::runtime::Runtime::new()
        .expect("tokio runtime")
        .block_on(async move { run_test(&url).await })
        .expect("admin mutation commit boundary test");
}

async fn run_test(url: &str) -> Result<()> {
    let fixture = Fixture::create(url).await?;
    let storage = PostgresStorage::new(
        fixture.pool.clone(),
        std::sync::Arc::new(cc_lb_clock::SystemClock),
    );
    storage.initialize().await?;

    upstream_mutations_return_committed_row(&storage).await?;
    upstream_record_decode_failure_rolls_back(&fixture.pool, &storage).await?;
    registry_label_returns_committed_row(&storage, &fixture.pool).await?;
    registry_label_decode_failure_rolls_back(&fixture.pool, &storage).await?;
    principal_mutations_return_committed_row_with_notification(&fixture.pool, &storage).await?;
    principal_notification_failure_rolls_back(&fixture, &storage).await?;
    upstream_and_plan_metadata_emit_notifications(&fixture.pool, &storage).await?;
    concurrent_principal_updates_return_conflict_not_fatal(&storage).await?;

    fixture.drop().await
}

async fn upstream_mutations_return_committed_row(storage: &PostgresStorage) -> Result<()> {
    let api = UpstreamStore::create(storage, api_key_upstream("committed-api")).await?;
    assert_committed_upstream(storage, &api).await?;

    let updated = UpstreamStore::update(
        storage,
        api.id,
        api.revision,
        UpstreamUpdate {
            name: Some("committed-api-renamed".to_owned()),
            api_key_ciphertext: Some(b"rotated".to_vec()),
            enabled: Some(false),
            ..UpstreamUpdate::default()
        },
    )
    .await?;
    ensure!(updated.revision == api.revision + 1);
    ensure!(!updated.enabled);
    assert_committed_upstream(storage, &updated).await?;

    let warmup = UpstreamStore::create(storage, warmup_upstream("committed-warmup")).await?;
    let cleared = UpstreamStore::clear_warmup_dialect_plugin(storage, warmup.id, warmup.revision)
        .await?
        .context("clear should match the current revision")?;
    ensure!(cleared.warmup_dialect_plugin.is_none());
    assert_committed_upstream(storage, &cleared).await?;
    let stale =
        UpstreamStore::clear_warmup_dialect_plugin(storage, warmup.id, warmup.revision).await?;
    ensure!(stale.is_none(), "stale clear keeps its no-row result");

    let oauth = UpstreamStore::create(storage, oauth_upstream("committed-oauth")).await?;
    let stored = UpstreamStore::store_oauth_tokens(
        storage,
        oauth.id,
        oauth.revision,
        tokens(b"second"),
        false,
    )
    .await?;
    ensure!(stored.oauth_token_generation == oauth.oauth_token_generation + 1);
    assert_committed_upstream(storage, &stored).await?;

    let refreshed =
        UpstreamStore::complete_refresh(storage, oauth.id, Uuid::new_v4(), tokens(b"third"))
            .await?;
    ensure!(refreshed.oauth_token_generation == stored.oauth_token_generation + 1);
    assert_committed_upstream(storage, &refreshed).await?;
    Ok(())
}

/// A trigger corrupts the stored base URL so the in-transaction record decode
/// fails. Before the commit-last change the mutation committed first and the
/// later pool reload failed, leaving the corrupt change durable.
async fn upstream_record_decode_failure_rolls_back(
    pool: &PgPool,
    storage: &PostgresStorage,
) -> Result<()> {
    let api = UpstreamStore::create(storage, api_key_upstream("rollback-api")).await?;
    let warmup = UpstreamStore::create(storage, warmup_upstream("rollback-warmup")).await?;
    let oauth = UpstreamStore::create(storage, oauth_upstream("rollback-oauth")).await?;
    install_upstream_corruption(pool).await?;

    let create = UpstreamStore::create(storage, api_key_upstream("rollback-create")).await;
    let update = UpstreamStore::update(
        storage,
        api.id,
        api.revision,
        UpstreamUpdate {
            enabled: Some(false),
            ..UpstreamUpdate::default()
        },
    )
    .await;
    let clear =
        UpstreamStore::clear_warmup_dialect_plugin(storage, warmup.id, warmup.revision).await;
    let store = UpstreamStore::store_oauth_tokens(
        storage,
        oauth.id,
        oauth.revision,
        tokens(b"lost"),
        false,
    )
    .await;
    let refresh =
        UpstreamStore::complete_refresh(storage, oauth.id, Uuid::new_v4(), tokens(b"lost")).await;

    remove_upstream_corruption(pool).await?;
    ensure!(create.is_err(), "create must surface the decode failure");
    ensure!(update.is_err(), "update must surface the decode failure");
    ensure!(
        clear.is_err(),
        "warmup clear must surface the decode failure"
    );
    ensure!(
        store.is_err(),
        "token store must surface the decode failure"
    );
    ensure!(refresh.is_err(), "refresh must surface the decode failure");

    ensure!(
        UpstreamStore::get_by_name(storage, "rollback-create")
            .await?
            .is_none(),
        "failed create must not commit"
    );
    for before in [&api, &warmup, &oauth] {
        let after = UpstreamStore::get_by_id(storage, before.id).await?;
        ensure!(
            after.as_ref() == Some(before),
            "failed mutation must leave {} unchanged: {after:?}",
            before.name
        );
    }
    Ok(())
}

async fn registry_label_returns_committed_row(
    storage: &PostgresStorage,
    pool: &PgPool,
) -> Result<()> {
    let id = insert_registry_entry(pool, "committed-label", 1).await?;
    let before = PluginRegistryStore::get_registry_entry_by_id(storage, id)
        .await?
        .context("registry entry exists")?;
    let updated = PluginRegistryStore::update_registry_label(
        storage,
        id,
        before.revision,
        Some("fresh".to_owned()),
    )
    .await?;
    ensure!(updated.label.as_deref() == Some("fresh"));
    ensure!(updated.revision == before.revision + 1);
    let committed = PluginRegistryStore::get_registry_entry_by_id(storage, id).await?;
    ensure!(committed.as_ref() == Some(&updated));
    Ok(())
}

/// A trigger stores undecodable hook metadata. Before the commit-last change
/// the label update committed, then its pool reload failed.
async fn registry_label_decode_failure_rolls_back(
    pool: &PgPool,
    storage: &PostgresStorage,
) -> Result<()> {
    let id = insert_registry_entry(pool, "rollback-label", 2).await?;
    let before = PluginRegistryStore::get_registry_entry_by_id(storage, id)
        .await?
        .context("registry entry exists")?;
    execute(
        pool,
        "CREATE FUNCTION corrupt_hook_metadata() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN NEW.hook_metadata := 'not json'; RETURN NEW; END $$",
    )
    .await?;
    execute(
        pool,
        "CREATE TRIGGER corrupt_hook_metadata BEFORE UPDATE ON wasm_registry_v2
         FOR EACH ROW EXECUTE FUNCTION corrupt_hook_metadata()",
    )
    .await?;

    let result = PluginRegistryStore::update_registry_label(
        storage,
        id,
        before.revision,
        Some("lost".to_owned()),
    )
    .await;

    execute(
        pool,
        "DROP TRIGGER corrupt_hook_metadata ON wasm_registry_v2",
    )
    .await?;
    execute(pool, "DROP FUNCTION corrupt_hook_metadata()").await?;
    ensure!(
        result.is_err(),
        "label update must surface the decode failure"
    );
    let after = PluginRegistryStore::get_registry_entry_by_id(storage, id).await?;
    ensure!(
        after.as_ref() == Some(&before),
        "failed label update must not commit: {after:?}"
    );
    Ok(())
}

async fn principal_mutations_return_committed_row_with_notification(
    pool: &PgPool,
    storage: &PostgresStorage,
) -> Result<()> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen(PRINCIPAL_CHANNEL).await?;

    let created =
        PrincipalStore::create(storage, principal_create("notify-principal"), 1_900_000_000)
            .await?;
    expect_principal_notification(&mut listener, created.id).await?;
    ensure!(PrincipalStore::get_by_id(storage, created.id).await? == Some(created.clone()));

    let updated = PrincipalStore::update(
        storage,
        created.id,
        created.revision,
        PrincipalUpdate {
            allowed_models: Some(vec!["claude-opus-*".to_owned()]),
            ..PrincipalUpdate::default()
        },
        1_900_000_001,
    )
    .await?
    .context("principal exists")?;
    ensure!(updated.revision == created.revision + 1);
    expect_principal_notification(&mut listener, created.id).await?;
    ensure!(PrincipalStore::get_by_id(storage, created.id).await? == Some(updated.clone()));

    let disabled =
        PrincipalStore::set_enabled(storage, created.id, updated.revision, false, 1_900_000_002)
            .await?
            .context("principal exists")?;
    ensure!(!disabled.enabled);
    expect_principal_notification(&mut listener, created.id).await?;
    ensure!(PrincipalStore::get_by_id(storage, created.id).await? == Some(disabled));
    Ok(())
}

/// Shadows `pg_notify(text, text)` ahead of `pg_catalog` in this schema's
/// search path with a function that always raises. Before the commit-last
/// change the principal mutation committed and only the later pool NOTIFY
/// failed, leaving the change durable without its notification. The failing
/// storage uses a pool opened after the shadow exists, so no connection holds
/// a statement already resolved to `pg_catalog.pg_notify`.
async fn principal_notification_failure_rolls_back(
    fixture: &Fixture,
    storage: &PostgresStorage,
) -> Result<()> {
    let pool = &fixture.pool;
    let existing =
        PrincipalStore::create(storage, principal_create("notify-failure"), 1_900_000_100).await?;
    execute(
        pool,
        "CREATE FUNCTION pg_notify(text, text) RETURNS void LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'notify unavailable'; END $$",
    )
    .await?;
    let failing_pool = fixture.fresh_pool().await?;
    let failing = PostgresStorage::new(
        failing_pool.clone(),
        std::sync::Arc::new(cc_lb_clock::SystemClock),
    );

    let create = PrincipalStore::create(
        &failing,
        principal_create("notify-failure-new"),
        1_900_000_101,
    )
    .await;
    let update = PrincipalStore::update(
        &failing,
        existing.id,
        existing.revision,
        PrincipalUpdate {
            allowed_models: Some(vec!["claude-opus-*".to_owned()]),
            ..PrincipalUpdate::default()
        },
        1_900_000_102,
    )
    .await;
    let set_enabled = PrincipalStore::set_enabled(
        &failing,
        existing.id,
        existing.revision,
        false,
        1_900_000_103,
    )
    .await;

    failing_pool.close().await;
    execute(pool, "DROP FUNCTION pg_notify(text, text)").await?;
    ensure!(
        create.is_err(),
        "create must surface the notification failure"
    );
    ensure!(
        update.is_err(),
        "update must surface the notification failure"
    );
    ensure!(
        set_enabled.is_err(),
        "set_enabled must surface the notification failure"
    );
    ensure!(
        PrincipalStore::get_by_name(storage, "notify-failure-new")
            .await?
            .is_none(),
        "failed create must not commit"
    );
    ensure!(
        PrincipalStore::get_by_id(storage, existing.id).await? == Some(existing),
        "failed principal updates must not commit"
    );
    Ok(())
}

async fn expect_principal_notification(listener: &mut PgListener, id: Uuid) -> Result<()> {
    let expected = id.to_string();
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(10), listener.recv())
            .await
            .context("principal notification was not delivered")??;
        if notification.channel() == PRINCIPAL_CHANNEL && notification.payload() == expected {
            return Ok(());
        }
    }
}

async fn expect_upstream_notification(listener: &mut PgListener, expected: &str) -> Result<()> {
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(10), listener.recv())
            .await
            .context("upstream notification was not delivered")??;
        if notification.channel() == "cclb_upstream_changed" && notification.payload() == expected {
            return Ok(());
        }
    }
}

async fn upstream_and_plan_metadata_emit_notifications(
    pool: &PgPool,
    storage: &PostgresStorage,
) -> Result<()> {
    let mut listener = PgListener::connect_with(pool).await?;
    listener.listen("cclb_upstream_changed").await?;

    let warmup = UpstreamStore::create(storage, warmup_upstream("split-notify-upstream")).await?;
    expect_upstream_notification(&mut listener, &warmup.id.to_string()).await?;

    UpstreamStore::set_status(
        storage,
        warmup.id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some("test-err".to_owned())),
            ..UpstreamStatusUpdate::default()
        },
    )
    .await?;
    expect_upstream_notification(&mut listener, &warmup.id.to_string()).await?;

    // Repeated identical validation errors and timestamp-only status writes
    // must NOT emit cclb_upstream_changed notifications (avoids rebuild loops).
    UpstreamStore::set_status(
        storage,
        warmup.id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some("test-err".to_owned())),
            last_apply_at_unix_secs: Some(Some(1_900_000_005)),
            ..UpstreamStatusUpdate::default()
        },
    )
    .await?;
    UpstreamStore::set_status(
        storage,
        warmup.id,
        UpstreamStatusUpdate {
            last_warmup_at_unix_secs: Some(Some(1_900_000_006)),
            ..UpstreamStatusUpdate::default()
        },
    )
    .await?;
    sqlx::query("SELECT pg_notify('cclb_upstream_changed', $1)")
        .bind("sentinel-no-status-noise")
        .execute(pool)
        .await?;
    loop {
        let notification = tokio::time::timeout(Duration::from_secs(10), listener.recv())
            .await
            .context("sentinel notification was not delivered")??;
        if notification.channel() == "cclb_upstream_changed" {
            ensure!(
                notification.payload() == "sentinel-no-status-noise",
                "unexpected upstream notification before sentinel: {}",
                notification.payload()
            );
            break;
        }
    }

    let cleared = UpstreamStore::clear_warmup_dialect_plugin(storage, warmup.id, warmup.revision)
        .await?
        .context("warmup cleared")?;
    expect_upstream_notification(&mut listener, &warmup.id.to_string()).await?;

    OrganizationMetadataStore::put_organization_metadata(
        storage,
        &OrganizationMetadataRecord {
            organization_uuid: "org-notify-h05".to_owned(),
            organization_name: Some("Org Notify".to_owned()),
            organization_type: Some("claude_max".to_owned()),
            rate_limit_tier: Some("default_claude_max_5x".to_owned()),
            seat_tier: None,
            has_extra_usage_enabled: None,
            billing_type: None,
            subscription_created_at_unix_secs: None,
            account_email: None,
            account_display_name: None,
            account_uuid: None,
            overage_credit_amount_minor_units: None,
            overage_credit_currency: None,
            overage_credit_granted: None,
            overage_credit_eligible: None,
            observed_at_unix_millis: 1_900_000_010,
            last_error: None,
            raw_profile: Some("{}".to_owned()),
            raw_overage_grant: None,
        },
    )
    .await?;
    expect_upstream_notification(&mut listener, "organization_metadata:org-notify-h05").await?;

    UpstreamSubscriptionMetadataStore::put_upstream_subscription_metadata(
        storage,
        &UpstreamSubscriptionMetadataRecord {
            upstream_id: warmup.id,
            organization_uuid: Some("org-notify-h05".to_owned()),
            organization_role: Some("admin".to_owned()),
            workspace_role: None,
            observed_at_unix_millis: 1_900_000_011,
            last_error: None,
            raw_roles: Some("{}".to_owned()),
            account_email: None,
            raw_bootstrap: Some("{}".to_owned()),
        },
    )
    .await?;
    expect_upstream_notification(
        &mut listener,
        &format!("subscription_metadata:{}", warmup.id),
    )
    .await?;

    PlanTierStore::append_upstream_plan_tier(
        storage,
        &UpstreamPlanTierRecord {
            upstream_id: warmup.id,
            organization_uuid: Some("org-notify-h05".to_owned()),
            organization_type: Some("claude_max".to_owned()),
            rate_limit_tier: Some("default_claude_max_5x".to_owned()),
            seat_tier: None,
            tier_key: Some("max_5x".to_owned()),
            resolution_source: TierResolutionSource::Builtin,
            resolved_ratio_snapshot: Some(5.0),
            observed_at_unix_millis: 1_900_000_012,
            effective_from_unix_millis: 1_900_000_012,
            effective_to_unix_millis: None,
            provenance: "test".to_owned(),
            created_at_unix_millis: 1_900_000_012,
        },
    )
    .await?;
    expect_upstream_notification(&mut listener, &format!("plan_tier:{}", warmup.id)).await?;

    UpstreamStore::soft_delete(storage, warmup.id, cleared.revision).await?;
    expect_upstream_notification(&mut listener, &warmup.id.to_string()).await?;
    Ok(())
}

async fn concurrent_principal_updates_return_conflict_not_fatal(
    storage: &PostgresStorage,
) -> Result<()> {
    let created =
        PrincipalStore::create(storage, principal_create("race-principal"), 1_900_000_200).await?;
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for i in 0..2 {
        let storage = storage.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            PrincipalStore::update(
                &storage,
                created.id,
                created.revision,
                PrincipalUpdate {
                    name: Some(format!("race-principal-{i}")),
                    ..PrincipalUpdate::default()
                },
                1_900_000_201 + i as u64,
            )
            .await
        }));
    }
    let mut ok_count = 0;
    let mut conflict_count = 0;
    for handle in handles {
        match handle.await? {
            Ok(Some(_)) => ok_count += 1,
            Err(StorageError::Conflict { .. }) => conflict_count += 1,
            other => anyhow::bail!("unexpected concurrent principal update result: {other:?}"),
        }
    }
    ensure!(ok_count == 1 && conflict_count == 1);

    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let mut scalar_handles = Vec::new();
    for enabled in [false, true] {
        let storage = storage.clone();
        let barrier = std::sync::Arc::clone(&barrier);
        scalar_handles.push(tokio::spawn(async move {
            barrier.wait().await;
            PrincipalStore::set_enabled(
                &storage,
                created.id,
                created.revision + 1,
                enabled,
                1_900_000_210,
            )
            .await
        }));
    }
    let mut ok_count = 0;
    let mut conflict_count = 0;
    for handle in scalar_handles {
        match handle.await? {
            Ok(Some(_)) => ok_count += 1,
            Err(StorageError::Conflict { .. }) => conflict_count += 1,
            other => anyhow::bail!("unexpected concurrent scalar update result: {other:?}"),
        }
    }
    ensure!(ok_count == 1 && conflict_count == 1);
    Ok(())
}

async fn assert_committed_upstream(
    storage: &PostgresStorage,
    returned: &UpstreamRecord,
) -> Result<()> {
    let committed = UpstreamStore::get_by_id(storage, returned.id).await?;
    ensure!(
        committed.as_ref() == Some(returned),
        "returned record must equal the committed row: returned {returned:?}, committed {committed:?}"
    );
    Ok(())
}

async fn install_upstream_corruption(pool: &PgPool) -> Result<()> {
    execute(
        pool,
        "CREATE FUNCTION corrupt_upstream_base_url() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN NEW.base_url := 'not a url'; RETURN NEW; END $$",
    )
    .await?;
    execute(
        pool,
        "CREATE TRIGGER corrupt_upstream_base_url BEFORE INSERT OR UPDATE ON upstream_spec_v1
         FOR EACH ROW EXECUTE FUNCTION corrupt_upstream_base_url()",
    )
    .await?;
    execute(
        pool,
        "CREATE FUNCTION corrupt_parent_upstream() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           UPDATE upstream_spec_v1 SET base_url = 'not a url' WHERE id = NEW.upstream_id;
           RETURN NULL;
         END $$",
    )
    .await?;
    for table in ["upstream_api_key_secret_v1", "upstream_oauth_token_v1"] {
        execute(
            pool,
            &format!(
                "CREATE TRIGGER corrupt_parent_upstream AFTER INSERT OR UPDATE ON {table}
                 FOR EACH ROW EXECUTE FUNCTION corrupt_parent_upstream()"
            ),
        )
        .await?;
    }
    Ok(())
}

async fn remove_upstream_corruption(pool: &PgPool) -> Result<()> {
    for table in ["upstream_api_key_secret_v1", "upstream_oauth_token_v1"] {
        execute(
            pool,
            &format!("DROP TRIGGER corrupt_parent_upstream ON {table}"),
        )
        .await?;
    }
    execute(pool, "DROP FUNCTION corrupt_parent_upstream()").await?;
    execute(
        pool,
        "DROP TRIGGER corrupt_upstream_base_url ON upstream_spec_v1",
    )
    .await?;
    execute(pool, "DROP FUNCTION corrupt_upstream_base_url()").await
}

async fn insert_registry_entry(pool: &PgPool, name: &str, seed: u8) -> Result<Uuid> {
    let id = Uuid::new_v4();
    let sha256 = vec![seed; 32];
    sqlx::query("INSERT INTO wasm_blobs_v2 (sha256, bytes, size_bytes) VALUES ($1, $2, 4)")
        .bind(&sha256)
        .bind(b"wasm".to_vec())
        .execute(pool)
        .await?;
    sqlx::query(
        "INSERT INTO wasm_registry_v2 (id, sha256, name, original_filename, label, uploaded_at, uploaded_by_admin_id)
         VALUES ($1, $2, $3, 'plugin.wasm', 'initial', NOW(), $4)",
    )
    .bind(id)
    .bind(&sha256)
    .bind(name)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;
    Ok(id)
}

async fn execute(pool: &PgPool, sql: &str) -> Result<()> {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .execute(pool)
        .await?;
    Ok(())
}

fn tokens(ciphertext: &[u8]) -> EncryptedOAuthTokens {
    EncryptedOAuthTokens::from_ciphertext(ciphertext.to_vec())
}

fn api_key_upstream(name: &str) -> UpstreamCreate {
    UpstreamCreate {
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id: Uuid::new_v4(),
        name: name.to_owned(),
        kind: UpstreamKind::AnthropicApiKey,
        base_url: Some(Url::parse("https://api.example.test/").expect("static url")),
        api_key_ciphertext: Some(b"initial".to_vec()),
        oauth_tokens: None,
        warmup_enabled: false,
        warmup_dialect_plugin: None,
        workspace_id: None,
        api_key_access: None,
    }
}

fn warmup_upstream(name: &str) -> UpstreamCreate {
    UpstreamCreate {
        warmup_enabled: true,
        warmup_dialect_plugin: Some(UpstreamWarmupDialectPlugin {
            wasm_registry_id: Uuid::new_v4(),
            config: serde_json::json!({ "dialect": "test" }),
            wire_version: None,
        }),
        ..api_key_upstream(name)
    }
}

fn oauth_upstream(name: &str) -> UpstreamCreate {
    UpstreamCreate {
        kind: UpstreamKind::AnthropicOauth,
        base_url: None,
        api_key_ciphertext: None,
        oauth_tokens: Some(OAuthTokensCreate {
            tokens: tokens(b"initial"),
            never_refresh: false,
        }),
        ..api_key_upstream(name)
    }
}

fn principal_create(name: &str) -> PrincipalCreate {
    PrincipalCreate {
        name: name.to_owned(),
        kind: PrincipalKind::Machine,
        allowed_models: vec!["claude-sonnet-*".to_owned()],
        allowed_upstreams: vec![],
        default_limits: vec![Limit {
            kind: LimitKind::Requests,
            window_secs: 60,
            cap_micros: 100,
        }],
        cache_keepalive: None,
        openai_oauth_compat: None,
    }
}

struct Fixture {
    isolated: crate::pg_test_support::IsolatedPg,
    pool: PgPool,
    options: PgConnectOptions,
}

impl Fixture {
    async fn create(url: &str) -> Result<Self> {
        let shared_options: PgConnectOptions = url.parse()?;
        let isolated =
            crate::pg_test_support::IsolatedPg::create_templated_or_empty_db(url).await?;
        // `pg_catalog` follows the test schema so a schema-local function can
        // deterministically shadow `pg_notify` for the rollback case.
        let options = isolated.connect_options_with_pg_catalog();
        // LISTEN/NOTIFY channels are database-wide; a schema fallback leaks events.
        if options.get_database() == shared_options.get_database() {
            isolated.drop().await?;
            anyhow::bail!(
                "notification tests require CI_POSTGRES_URL to allow creating a database"
            );
        }
        let pool = match PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await
        {
            Ok(pool) => pool,
            Err(error) => {
                let _ = isolated.drop().await;
                return Err(error.into());
            }
        };
        Ok(Self {
            isolated,
            pool,
            options,
        })
    }

    /// Opens a pool with no previously prepared statements.
    async fn fresh_pool(&self) -> Result<PgPool> {
        Ok(PgPoolOptions::new()
            .max_connections(1)
            .connect_with(self.options.clone())
            .await?)
    }

    async fn drop(self) -> Result<()> {
        self.pool.close().await;
        self.isolated.drop().await
    }
}
