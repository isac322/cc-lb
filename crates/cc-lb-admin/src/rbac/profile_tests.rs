use std::sync::Arc;

use cc_lb_storage_api::{
    AuditQueryScope, AuditStore, MetaStore, RBAC_BUILTIN_ADMIN_ID, RbacActorKind, Storage,
};
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite};

use super::*;
use crate::auth::{AdminAuthProvider, ProviderOutcome, static_token::StaticTokenProvider};
use crate::rbac::{reconcile_startup, tests::with_postgres};

const ISSUER: &str = "https://identity.example";
const ACCESS_HEADER: &str = "x-intended-access-jwt";
const BEARER: &str = "synthetic-test-bearer";
const NOW: u64 = 4;

fn access(audience: &str) -> AdminAuthConfig {
    AdminAuthConfig {
        providers: vec![AdminAuthProviderConfig::CloudflareAccess {
            id: "test-access".to_owned(),
            team_domain: ISSUER.to_owned(),
            audiences: vec![audience.to_owned()],
            header: ACCESS_HEADER.to_owned(),
        }],
    }
}

fn static_provider(id: &str) -> AdminAuthProviderConfig {
    AdminAuthProviderConfig::StaticToken {
        id: id.to_owned(),
        token_env: "CC_LB_PROFILE_FIXTURE_TOKEN".to_owned(),
    }
}

async fn enforced_policy() -> (SqliteStorage, RbacSnapshot) {
    let store = open_sqlite("sqlite::memory:", Arc::new(cc_lb_clock::SystemClock))
        .await
        .unwrap();
    store.initialize().await.unwrap();
    let snapshot = seed_enforced_policy(&store).await;
    (store, snapshot)
}

async fn seed_enforced_policy(store: &dyn Storage) -> RbacSnapshot {
    reconcile_startup(store, &access("aud1"), NOW)
        .await
        .unwrap();
    let mut ops = vec![RbacWriteOp::UpdateSettings {
        mode: Some(RbacMode::Enforce),
        default_role_id: None,
        catalog_epoch: None,
        admission_profile_fingerprint: None,
    }];
    for subject in ["alice", "bob"] {
        ops.push(RbacWriteOp::InsertActor {
            id: subject.to_owned(),
            authority: ISSUER.to_owned(),
            subject: subject.to_owned(),
            kind: RbacActorKind::Human,
            email: None,
            display_name: None,
        });
        ops.push(RbacWriteOp::InsertBinding {
            id: subject.to_owned(),
            actor_id: subject.to_owned(),
            role_id: RBAC_BUILTIN_ADMIN_ID.to_owned(),
        });
    }
    store
        .rbac_write(
            &move |_| {
                Ok(RbacWritePlan {
                    ops: ops.clone(),
                    audit: Vec::new(),
                })
            },
            NOW,
        )
        .await
        .unwrap()
        .unwrap()
}

// The command's preflight seam uses the real chain and an isolated Access
// provider fixture with a different audience, without an external IdP.
struct AudienceFixture;

#[async_trait::async_trait]
impl AdminAuthProvider for AudienceFixture {
    fn id(&self) -> &str {
        "test-access"
    }

    async fn authenticate(&self, headers: &HeaderMap) -> ProviderOutcome {
        let Some(value) = headers.get(ACCESS_HEADER) else {
            return ProviderOutcome::NotPresent;
        };
        let Some(subject) = value
            .to_str()
            .ok()
            .and_then(|jwt| jwt.strip_prefix("aud2:"))
        else {
            return ProviderOutcome::Rejected("fixture_audience_mismatch");
        };
        ProviderOutcome::Verified(AdminIdentity {
            authority: ISSUER.to_owned(),
            subject: subject.to_owned(),
            kind: AdminActorKind::Human,
            provider_id: self.id().to_owned(),
            email: None,
            display_name: None,
            groups: Vec::new(),
            expires_at_unix_secs: None,
            view_as_role: None,
        })
    }
}

async fn prepare_access(jwt: &str) -> Result<AdmissionProfileReplacement, ProfileReplaceError> {
    let config = access("aud2");
    AdmissionProfileReplacement::prepare_with(
        AdmissionProfile::from_config(&config).unwrap(),
        &config,
        &AdminAuthenticator::new(vec![Arc::new(AudienceFixture)]),
        Some(AdmissionPreflight::AccessJwt {
            jwt,
            provider_id: None,
        }),
    )
    .await
}

fn fingerprint(snapshot: &RbacSnapshot) -> &str {
    snapshot
        .settings
        .admission_profile_fingerprint
        .as_deref()
        .unwrap()
}

fn rejected(result: Result<RbacSettingsRow, ProfileReplaceError>, reason: &str) {
    assert!(
        matches!(result, Err(ProfileReplaceError::Rejected { ref code, .. }) if code == reason),
        "{result:?}"
    );
}

#[tokio::test]
async fn m_pre_enforce_rechecks_the_verified_manager_under_the_lock() {
    let (store, before) = enforced_policy().await;
    assert_preflight_rechecks_manager(&store, before).await;
}

#[tokio::test]
async fn m_pre_enforce_rechecks_the_verified_manager_under_the_lock_postgres() {
    with_postgres(async |store| {
        let before = seed_enforced_policy(&store).await;
        assert_preflight_rechecks_manager(&store, before).await;
    })
    .await;
}

async fn assert_preflight_rechecks_manager(store: &dyn Storage, before: RbacSnapshot) {
    let config = access("aud2");
    let unverified = AdmissionProfileReplacement::prepare(&config, None)
        .await
        .unwrap();
    rejected(
        unverified
            .commit(store, fingerprint(&before), before.settings.etag, NOW)
            .await,
        "manager_preflight_required",
    );
    assert!(matches!(
        prepare_access("aud1:alice").await,
        Err(ProfileReplaceError::Authentication(
            AdminAuthError::Rejected(_)
        ))
    ));
    assert_eq!(store.rbac_snapshot().await.unwrap(), before);

    let alice = prepare_access("aud2:alice").await.unwrap();
    // Another writer disables Alice after preflight; Bob remains a manager.
    let disabled = store
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: vec![
                        RbacWriteOp::UpdateActor {
                            actor_id: "alice".to_owned(),
                            disabled: Some(true),
                        },
                        RbacWriteOp::SoftDeleteBinding {
                            binding_id: "alice".to_owned(),
                        },
                    ],
                    audit: Vec::new(),
                })
            },
            NOW,
        )
        .await
        .unwrap()
        .unwrap();
    rejected(
        alice
            .commit(store, fingerprint(&before), before.settings.etag, NOW)
            .await,
        "actor_disabled",
    );
    assert_eq!(store.rbac_snapshot().await.unwrap(), disabled);

    let bob = prepare_access("aud2:bob").await.unwrap();
    let committed = bob
        .commit(store, fingerprint(&before), before.settings.etag, NOW)
        .await
        .unwrap();
    let mut expected = disabled;
    expected.settings.admission_profile_fingerprint = Some(
        AdmissionProfile::from_config(&config)
            .unwrap()
            .fingerprint()
            .to_owned(),
    );
    expected.settings.etag += 1;
    assert_eq!(committed, expected.settings);
    assert_eq!(store.rbac_snapshot().await.unwrap(), expected);
    assert_eq!(committed.mode, RbacMode::Enforce);
    assert_ne!(fingerprint(&before), fingerprint(&expected));
    let rows = store
        .query_recent_audit(
            AuditQueryScope::AdminActionRoute {
                action: "rbac_admission_profile_replace",
                route: "cli:admin-profile replace",
            },
            NOW,
            NOW + 1,
            10,
            true,
        )
        .await
        .unwrap();
    let [audit] = rows.as_slice() else {
        panic!("expected exactly one replacement audit")
    };
    assert_eq!(audit.actor_authority.as_deref(), Some("cc-lb"));
    assert_eq!(audit.actor_subject.as_deref(), Some("deployment"));
    assert_eq!(audit.actor_kind.as_deref(), Some("system"));
    assert_eq!(
        audit.payload,
        Some(json!({
            "before": {"admission_profile_fingerprint": fingerprint(&before)},
            "after": {"admission_profile_fingerprint": fingerprint(&expected)},
            "mode": "enforce",
            "catalog_epoch": CATALOG.epoch,
        }))
    );
}

#[tokio::test]
async fn m_fp_replacement_rejects_stale_cas_and_wrong_epoch() {
    let (store, before) = enforced_policy().await;
    assert_replacement_checks_cas_and_epoch(&store, before).await;
}

#[tokio::test]
async fn m_fp_replacement_rejects_stale_cas_and_wrong_epoch_postgres() {
    with_postgres(async |store| {
        let before = seed_enforced_policy(&store).await;
        assert_replacement_checks_cas_and_epoch(&store, before).await;
    })
    .await;
}

async fn assert_replacement_checks_cas_and_epoch(store: &dyn Storage, before: RbacSnapshot) {
    for (expected_fingerprint, expected_etag) in [
        ("0".repeat(64), before.settings.etag),
        (fingerprint(&before).to_owned(), before.settings.etag - 1),
    ] {
        let replacement = prepare_access("aud2:bob").await.unwrap();
        rejected(
            replacement
                .commit(store, &expected_fingerprint, expected_etag, NOW)
                .await,
            "stale_profile_preconditions",
        );
    }
    assert_eq!(store.rbac_snapshot().await.unwrap(), before);
    let newer = store
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: vec![RbacWriteOp::UpdateSettings {
                        mode: None,
                        default_role_id: None,
                        catalog_epoch: Some(CATALOG.epoch + 1),
                        admission_profile_fingerprint: None,
                    }],
                    audit: Vec::new(),
                })
            },
            NOW,
        )
        .await
        .unwrap()
        .unwrap();
    rejected(
        prepare_access("aud2:bob")
            .await
            .unwrap()
            .commit(store, fingerprint(&newer), newer.settings.etag, NOW)
            .await,
        "rbac_catalog_epoch_mismatch",
    );
    assert_eq!(store.rbac_snapshot().await.unwrap(), newer);
}

#[tokio::test]
async fn m_pre_static_only_replacement_requires_a_working_bearer() {
    let (store, before) = enforced_policy().await;
    let mut config = AdminAuthConfig {
        providers: vec![static_provider("test-recovery")],
    };
    let authenticator = AdminAuthenticator::new(vec![Arc::new(StaticTokenProvider::new(
        "test-recovery",
        BEARER.to_owned(),
    ))]);
    let prepare = |credential| {
        AdmissionProfileReplacement::prepare_with(
            AdmissionProfile::from_config(&config).unwrap(),
            &config,
            &authenticator,
            credential,
        )
    };
    let unverified = prepare(None).await.unwrap();
    rejected(
        unverified
            .commit(&store, fingerprint(&before), before.settings.etag, NOW)
            .await,
        "bearer_preflight_required",
    );
    assert!(matches!(
        prepare(Some(AdmissionPreflight::Bearer("wrong"))).await,
        Err(ProfileReplaceError::Authentication(
            AdminAuthError::Rejected("static_token_mismatch")
        ))
    ));
    assert_eq!(store.rbac_snapshot().await.unwrap(), before);
    let update = prepare(Some(AdmissionPreflight::Bearer(BEARER)))
        .await
        .unwrap()
        .commit(&store, fingerprint(&before), before.settings.etag, NOW)
        .await
        .unwrap();
    assert_eq!(update.mode, RbacMode::Enforce);
    assert_eq!(update.etag, before.settings.etag + 1);
    assert_eq!(
        update.admission_profile_fingerprint.as_deref(),
        Some(
            AdmissionProfile::from_config(&config)
                .unwrap()
                .fingerprint()
        )
    );
    let after = store.rbac_snapshot().await.unwrap();
    assert_eq!(after.actors, before.actors);
    let audit = store
        .query_recent_audit(AuditQueryScope::All, NOW, NOW + 1, 10, true)
        .await
        .unwrap();
    assert!(!serde_json::to_string(&audit).unwrap().contains(BEARER));

    config.providers.push(static_provider("duplicate-recovery"));
    assert!(matches!(
        AdmissionProfileReplacement::prepare(&config, None).await,
        Err(ProfileReplaceError::Profile(
            AdmissionProfileError::MultipleStaticTokens
        ))
    ));
    assert_eq!(store.rbac_snapshot().await.unwrap(), after);
}

#[tokio::test]
async fn m_pre_mixed_profile_cannot_use_break_glass_in_place_of_a_manager() {
    let (store, before) = enforced_policy().await;
    let mut config = access("aud2");
    config.providers.push(static_provider("test-recovery"));
    let authenticator = AdminAuthenticator::new(vec![
        Arc::new(AudienceFixture),
        Arc::new(StaticTokenProvider::new("test-recovery", BEARER.to_owned())),
    ]);
    let replacement = AdmissionProfileReplacement::prepare_with(
        AdmissionProfile::from_config(&config).unwrap(),
        &config,
        &authenticator,
        Some(AdmissionPreflight::Bearer(BEARER)),
    )
    .await
    .unwrap();
    rejected(
        replacement
            .commit(&store, fingerprint(&before), before.settings.etag, NOW)
            .await,
        "manager_preflight_required",
    );
    assert_eq!(store.rbac_snapshot().await.unwrap(), before);
}

#[tokio::test]
async fn m_fp_replacement_rolls_back_if_audit_fails() {
    let (store, before) = enforced_policy().await;
    sqlx::query("CREATE TRIGGER reject_profile_audit BEFORE INSERT ON audit_log_v1\n        WHEN NEW.admin_action = 'rbac_admission_profile_replace'\n        BEGIN SELECT RAISE(ABORT, 'fixture: audit unavailable'); END")
        .execute(store.pool()).await.unwrap();
    let result = prepare_access("aud2:bob")
        .await
        .unwrap()
        .commit(&store, fingerprint(&before), before.settings.etag, NOW)
        .await;
    assert!(matches!(result, Err(ProfileReplaceError::Storage(_))));
    assert_eq!(store.rbac_snapshot().await.unwrap(), before);
}
