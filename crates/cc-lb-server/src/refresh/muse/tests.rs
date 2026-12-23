use super::*;

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use cc_lb_aead::OAuthTokenBundle;
use cc_lb_storage_api::UpstreamCreate;
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_sqlite::SqliteStorage;
use serde_json::{Value, json};
use tokio::sync::Notify;

const OAUTH_TOKEN: &str = "muse-oauth-test";
const FIRST_KEY: &str = "LLM_1_test";
const SECOND_KEY: &str = "LLM_2_test";

struct ExchangeServer {
    reply: Mutex<(StatusCode, Value)>,
    calls: AtomicUsize,
    entered: Notify,
    /// When set, a call waits here after announcing itself.
    hold: Option<Notify>,
}

async fn serve_exchange(
    State(server): State<Arc<ExchangeServer>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    assert_eq!(headers["authorization"], format!("Bearer {OAUTH_TOKEN}"));
    server.calls.fetch_add(1, Ordering::SeqCst);
    server.entered.notify_one();
    if let Some(hold) = &server.hold {
        hold.notified().await;
    }
    let (status, body) = server.reply.lock().expect("reply").clone();
    (status, Json(body))
}

fn exchange_body(api_key: &str) -> Value {
    json!({
        "api_key": api_key, "base_url": "https://api.meta.ai/v1",
        "is_subs_active": true, "user_email": "Alice@Example.com",
        "subs_usage": {"window": {"used_percent": 1}}
    })
}

fn bundle(access_token: &str, api_key: &str) -> OAuthTokenBundle {
    OAuthTokenBundle::for_muse(
        access_token.to_owned(),
        None,
        Some("alice@example.com".to_owned()),
        MuseMintedKey {
            api_key: api_key.to_owned(),
            minted_at_unix_secs: 1,
            api_origin: "https://api.meta.ai/".to_owned(),
        },
    )
}

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<SqliteStorage>,
    server: Arc<ExchangeServer>,
    renewer: Arc<MuseKeyRenewer>,
    upstream: UpstreamRecord,
}

impl Fixture {
    async fn new(status: StatusCode, body: Value, held: bool) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let storage = cc_lb_storage_sqlite::open_sqlite(
            &format!("sqlite://{}", dir.path().join("muse.sqlite").display()),
            clock.clone(),
        )
        .await
        .expect("open storage");
        storage.initialize().await.expect("initialize storage");
        let storage = Arc::new(storage);
        let aead = Arc::new(AeadService::from_master_key([7; 32]));

        let server = Arc::new(ExchangeServer {
            reply: Mutex::new((status, body)),
            calls: AtomicUsize::new(0),
            entered: Notify::new(),
            hold: held.then(Notify::new),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind exchange");
        let endpoint = format!("http://{}/key", listener.local_addr().expect("address"));
        let app = Router::new()
            .route("/key", post(serve_exchange))
            .with_state(server.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });

        let created = UpstreamStore::create(
            storage.as_ref(),
            UpstreamCreate {
                id: Uuid::new_v4(),
                name: "muse".to_owned(),
                kind: UpstreamKind::MuseOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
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
        .expect("create upstream");
        let encrypted = EncryptedOAuthTokens::encrypt(
            &aead,
            &bundle(OAUTH_TOKEN, FIRST_KEY),
            created.id.as_bytes(),
        )
        .expect("encrypt");
        let upstream = storage
            .store_oauth_tokens(created.id, created.revision, encrypted, true)
            .await
            .expect("store credential");
        let renewer = Arc::new(MuseKeyRenewer {
            upstreams: storage.clone(),
            meta: storage.clone(),
            audit: Some(storage.clone()),
            aead,
            clock,
            replica_id: Uuid::new_v4(),
            cancel: CancellationToken::new(),
            endpoint: Arc::from(endpoint),
        });
        Self {
            _dir: dir,
            storage,
            server,
            renewer,
            upstream,
        }
    }

    async fn renew(&self) -> Result<MuseRenewal, RefreshError> {
        self.renewer
            .renew(self.upstream.id, self.upstream.oauth_token_generation)
            .await
    }

    async fn stored(&self) -> (UpstreamRecord, OAuthTokenBundle) {
        let record = self
            .storage
            .get_by_id(self.upstream.id)
            .await
            .expect("load")
            .expect("upstream");
        let bundle = record
            .oauth_credentials
            .as_ref()
            .expect("credential")
            .decrypt(&self.renewer.aead, record.id.as_bytes())
            .expect("decrypt");
        (record, bundle)
    }
}

#[tokio::test]
async fn an_unchanged_key_is_confirmed_without_a_new_generation() {
    let fixture = Fixture::new(StatusCode::OK, exchange_body(FIRST_KEY), false).await;
    let Ok(MuseRenewal::Exchanged { upstream, exchange }) = fixture.renew().await else {
        panic!("exchange succeeds");
    };
    assert_eq!(
        upstream.oauth_token_generation,
        fixture.upstream.oauth_token_generation
    );
    assert!(exchange.subs_usage.is_some());
    // The lease is free again: a second renewal exchanges immediately.
    assert!(matches!(
        fixture.renew().await,
        Ok(MuseRenewal::Exchanged { .. })
    ));
    assert_eq!(fixture.server.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_changed_key_replaces_only_the_minted_key_under_the_next_generation() {
    let fixture = Fixture::new(StatusCode::OK, exchange_body(SECOND_KEY), false).await;
    assert!(matches!(
        fixture.renew().await,
        Ok(MuseRenewal::Exchanged { .. })
    ));
    let (record, stored) = fixture.stored().await;
    assert_eq!(
        record.oauth_token_generation,
        fixture.upstream.oauth_token_generation + 1
    );
    assert!(record.oauth_never_refresh);
    assert_eq!(stored.access_token, OAUTH_TOKEN);
    assert_eq!(stored.inference_secret(), SECOND_KEY);
    assert_eq!(stored.known_expires_at_unix_secs(), None);
    // A caller still holding the old generation adopts the stored key.
    assert!(matches!(fixture.renew().await, Ok(MuseRenewal::Superseded)));
    assert_eq!(fixture.server.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_exchange_for_another_account_is_rejected_for_the_same_and_a_new_key() {
    for key in [FIRST_KEY, SECOND_KEY] {
        let mut body = exchange_body(key);
        body["user_email"] = json!("mallory@example.com");
        let fixture = Fixture::new(StatusCode::OK, body, false).await;
        assert!(matches!(
            fixture.renew().await,
            Err(RefreshError::AccountMismatch)
        ));
        let (record, stored) = fixture.stored().await;
        assert_eq!(
            record.oauth_token_generation,
            fixture.upstream.oauth_token_generation
        );
        assert_eq!(record.last_apply_error, None);
        assert_eq!(stored.inference_secret(), FIRST_KEY);
        assert_eq!(stored.account_id.as_deref(), Some("alice@example.com"));

        // The lease is free, and the stored account can still renew.
        *fixture.server.reply.lock().expect("reply") = (StatusCode::OK, exchange_body(key));
        assert!(matches!(
            fixture.renew().await,
            Ok(MuseRenewal::Exchanged { .. })
        ));
    }
}

#[tokio::test]
async fn a_moved_api_origin_is_rejected_unless_the_operator_routes_there() {
    use cc_lb_storage_api::UpstreamUpdate;

    let moved = |key| {
        let mut body = exchange_body(key);
        body["base_url"] = json!("https://eu.meta.ai/v1");
        body
    };
    for key in [FIRST_KEY, SECOND_KEY] {
        let fixture = Fixture::new(StatusCode::OK, moved(key), false).await;
        let Err(error) = fixture.renew().await else {
            panic!("a key for another origin was accepted");
        };
        assert!(matches!(error, RefreshError::OriginChanged));
        assert!(!error.to_string().contains(key));
        let (record, stored) = fixture.stored().await;
        assert_eq!(
            record.oauth_token_generation,
            fixture.upstream.oauth_token_generation
        );
        assert_eq!(stored.inference_secret(), FIRST_KEY);
    }

    // The operator moved the destination, or routes through a gateway.
    for destination in ["https://eu.meta.ai/", "https://gateway.example.com/muse/"] {
        let fixture = Fixture::new(StatusCode::OK, moved(SECOND_KEY), false).await;
        UpstreamStore::update(
            fixture.storage.as_ref(),
            fixture.upstream.id,
            fixture.upstream.revision,
            UpstreamUpdate {
                base_url: Some(Some(destination.parse().expect("url"))),
                ..UpstreamUpdate::default()
            },
        )
        .await
        .expect("move destination");
        assert!(matches!(
            fixture.renew().await,
            Ok(MuseRenewal::Exchanged { .. })
        ));
        assert_eq!(fixture.stored().await.1.inference_secret(), SECOND_KEY);
    }
}

#[tokio::test]
async fn a_rejected_oauth_token_requires_reconnecting_but_other_failures_do_not() {
    for status in [
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::FORBIDDEN,
        StatusCode::BAD_GATEWAY,
    ] {
        let fixture = Fixture::new(status, json!({}), false).await;
        assert!(matches!(
            fixture.renew().await,
            Ok(MuseRenewal::Failed(MuseExchangeError::Status(seen))) if seen == status
        ));
        assert_eq!(fixture.stored().await.0.last_apply_error, None);
    }

    let fixture = Fixture::new(
        StatusCode::UNAUTHORIZED,
        json!({"title": "Authentication Error", "status": 401}),
        false,
    )
    .await;
    assert!(matches!(fixture.renew().await, Ok(MuseRenewal::Rejected)));
    let (record, stored) = fixture.stored().await;
    assert_eq!(record.last_apply_error.as_deref(), Some("status_401"));
    assert_eq!(stored.inference_secret(), FIRST_KEY);
    assert!(matches!(
        fixture.renew().await,
        Ok(MuseRenewal::ReconnectRequired)
    ));
    assert_eq!(fixture.server.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn concurrent_workers_share_the_lease_and_run_one_exchange() {
    let fixture = Fixture::new(StatusCode::OK, exchange_body(SECOND_KEY), true).await;
    let (id, generation) = (fixture.upstream.id, fixture.upstream.oauth_token_generation);
    let renewer = fixture.renewer.clone();
    let first = tokio::spawn(async move { renewer.renew(id, generation).await });
    fixture.server.entered.notified().await;
    assert!(matches!(fixture.renew().await, Ok(MuseRenewal::LeaseHeld)));
    fixture.server.hold.as_ref().expect("held").notify_one();
    assert!(matches!(
        first.await.expect("first renewal"),
        Ok(MuseRenewal::Exchanged { .. })
    ));
    assert!(matches!(fixture.renew().await, Ok(MuseRenewal::Superseded)));
    assert_eq!(fixture.server.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_reconnect_during_the_exchange_wins_for_success_and_rejection() {
    for (status, body) in [
        (StatusCode::OK, exchange_body(SECOND_KEY)),
        (StatusCode::UNAUTHORIZED, json!({})),
    ] {
        let fixture = Fixture::new(status, body, true).await;
        let (id, generation) = (fixture.upstream.id, fixture.upstream.oauth_token_generation);
        let renewer = fixture.renewer.clone();
        let renewal = tokio::spawn(async move { renewer.renew(id, generation).await });
        fixture.server.entered.notified().await;

        let reconnected = EncryptedOAuthTokens::encrypt(
            &fixture.renewer.aead,
            &bundle("reconnected-oauth-test", "LLM_3_test"),
            id.as_bytes(),
        )
        .expect("encrypt");
        fixture
            .storage
            .store_oauth_tokens(id, fixture.upstream.revision, reconnected, true)
            .await
            .expect("reconnect");
        fixture.server.hold.as_ref().expect("held").notify_one();

        assert!(matches!(
            renewal.await.expect("renewal task"),
            Ok(MuseRenewal::Superseded)
        ));
        let (record, stored) = fixture.stored().await;
        assert_eq!(stored.inference_secret(), "LLM_3_test");
        assert_eq!(record.last_apply_error, None);
    }
}

#[tokio::test]
async fn a_storage_failure_keeps_the_old_key_and_frees_the_lease() {
    let fixture = Fixture::new(StatusCode::OK, exchange_body(SECOND_KEY), false).await;
    sqlx::query(
        "CREATE TRIGGER fail_token_write BEFORE UPDATE ON upstream_oauth_token_v1
         BEGIN SELECT RAISE(ABORT, 'injected write failure'); END",
    )
    .execute(fixture.storage.pool())
    .await
    .expect("install failure");
    let error = fixture.renew().await.err().expect("commit fails");
    let rendered = format!("{error} {error:?}");
    for secret in [OAUTH_TOKEN, FIRST_KEY, SECOND_KEY] {
        assert!(!rendered.contains(secret));
    }
    let (record, stored) = fixture.stored().await;
    assert_eq!(stored.inference_secret(), FIRST_KEY);
    assert_eq!(record.last_apply_error, None);

    sqlx::query("DROP TRIGGER fail_token_write")
        .execute(fixture.storage.pool())
        .await
        .expect("remove failure");
    assert!(matches!(
        fixture.renew().await,
        Ok(MuseRenewal::Exchanged { .. })
    ));
    assert_eq!(fixture.stored().await.1.inference_secret(), SECOND_KEY);
}
