use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_storage_api::{
    DefaultPrincipalPluginChainEntryInput, FederationConnectChoice, FederationIssuerCreate,
    FederationIssuerUpdate, FederationJitTemplate, FederationMappingMode, FederationMatchClaims,
    FederationRuleCreate, FederationRuleUpdate, FederationSigningKeyCreate, FederationStore,
    PluginRegistryStore, PluginSlotKind, PrincipalCreate, PrincipalKind, PrincipalStore,
    SigningKeyStatus, StorageError, WasmBlob, WasmRegistryEntryInput, sparse_order,
};
use serde_json::json;
use tokio::task::JoinSet;
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

const BASE_TS: u64 = 1_950_000_000;

pub async fn run_all<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore + PluginRegistryStore + 'static,
{
    issuer_and_rule_crud_and_revision_conflicts(Arc::clone(&backend)).await?;
    delete_issuer_with_rules_is_restricted(Arc::clone(&backend)).await?;
    connect_choice_is_revisioned_and_apart_from_issuers(Arc::clone(&backend)).await?;
    external_identity_cross_authority_isolation(Arc::clone(&backend)).await?;
    jit_identity_concurrent_race_and_non_resurrection(Arc::clone(&backend)).await?;
    jit_principal_inherits_default_plugin_chains(Arc::clone(&backend)).await?;
    signing_key_bootstrap_rotate_and_retire(Arc::clone(&backend)).await?;
    revision_fingerprint_tracks_mutations(backend).await?;
    Ok(())
}

async fn issuer_and_rule_crud_and_revision_conflicts<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore,
{
    with_conformance_fixture(backend, |storage| async move {
        let issuer = storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("google-corp".to_owned()),
                    name: "google-corp".to_owned(),
                    issuer_url: "https://accounts.google.com".to_owned(),
                    jwks_uri: Some("https://www.googleapis.com/oauth2/v3/certs".to_owned()),
                    inline_jwks: None,
                    proxy_header: Some("Cf-Access-Jwt-Assertion".to_owned()),
                    fallback_subject_claim: Some("common_name".to_owned()),
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: true,
                },
                BASE_TS,
            )
            .await?;
        ensure!(issuer.id == "google-corp");
        ensure!(issuer.revision == 0);
        ensure!(issuer.seeded_by_config);
        ensure!(issuer.proxy_header.as_deref() == Some("cf-access-jwt-assertion"));
        ensure!(issuer.fallback_subject_claim.as_deref() == Some("common_name"));

        ensure!(storage.get_federation_issuer(&issuer.id).await? == Some(issuer.clone()));
        ensure!(
            storage
                .get_federation_issuer_by_url("https://accounts.google.com")
                .await?
                == Some(issuer.clone())
        );

        let updated = storage
            .update_federation_issuer(
                &issuer.id,
                0,
                FederationIssuerUpdate {
                    audiences: Some(vec!["cc-lb".to_owned(), "cc-lb-staging".to_owned()]),
                    ..Default::default()
                },
                BASE_TS + 10,
            )
            .await?
            .expect("issuer exists");
        ensure!(updated.revision == 1);
        ensure!(updated.audiences.len() == 2);
        ensure!(updated.proxy_header.as_deref() == Some("cf-access-jwt-assertion"));
        ensure!(updated.fallback_subject_claim.as_deref() == Some("common_name"));

        let cleared = storage
            .update_federation_issuer(
                &issuer.id,
                1,
                FederationIssuerUpdate {
                    proxy_header: Some(None),
                    fallback_subject_claim: Some(None),
                    ..Default::default()
                },
                BASE_TS + 11,
            )
            .await?
            .expect("issuer exists");
        ensure!(cleared.revision == 2);
        ensure!(cleared.proxy_header.is_none());
        ensure!(cleared.fallback_subject_claim.is_none());

        let reset = storage
            .update_federation_issuer(
                &issuer.id,
                2,
                FederationIssuerUpdate {
                    proxy_header: Some(Some("X-Goog-IAP-JWT-Assertion".to_owned())),
                    fallback_subject_claim: Some(Some("clientId".to_owned())),
                    ..Default::default()
                },
                BASE_TS + 12,
            )
            .await?
            .expect("issuer exists");
        ensure!(reset.revision == 3);
        ensure!(reset.proxy_header.as_deref() == Some("x-goog-iap-jwt-assertion"));
        ensure!(reset.fallback_subject_claim.as_deref() == Some("clientId"));

        for bad_hdr in ["", "Authorization", "x-api-key", "bad header", "-bad"] {
            let rejected = storage
                .update_federation_issuer(
                    &issuer.id,
                    3,
                    FederationIssuerUpdate {
                        proxy_header: Some(Some(bad_hdr.to_owned())),
                        ..Default::default()
                    },
                    BASE_TS + 13,
                )
                .await;
            ensure!(
                matches!(rejected, Err(StorageError::InvalidInput { .. })),
                "expected InvalidInput for invalid proxy_header {bad_hdr:?}, got {rejected:?}"
            );
        }

        for bad_claim in ["", "sub", "SUB", "email", "1bad", "bad claim"] {
            let rejected = storage
                .update_federation_issuer(
                    &issuer.id,
                    3,
                    FederationIssuerUpdate {
                        fallback_subject_claim: Some(Some(bad_claim.to_owned())),
                        ..Default::default()
                    },
                    BASE_TS + 13,
                )
                .await;
            ensure!(
                matches!(rejected, Err(StorageError::InvalidInput { .. })),
                "expected InvalidInput for invalid fallback_subject_claim {bad_claim:?}, got {rejected:?}"
            );
        }

        let stale = storage
            .update_federation_issuer(
                &issuer.id,
                0,
                FederationIssuerUpdate {
                    enabled: Some(false),
                    ..Default::default()
                },
                BASE_TS + 20,
            )
            .await;
        ensure!(matches!(stale, Err(StorageError::Conflict { .. })));

        let target = PrincipalStore::create(
            &*storage,
            PrincipalCreate {
                name: "shared-team".to_owned(),
                kind: PrincipalKind::Machine,
                allowed_models: vec![],
                allowed_upstreams: vec![],
                default_limits: vec![],
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            BASE_TS,
        )
        .await?;

        let rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("rule-1".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "corp-engineers".to_owned(),
                    match_claims: FederationMatchClaims {
                        email_domain: Some("example.com".to_owned()),
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::ExplicitPrincipal,
                    target_principal_id: Some(target.id),
                    jit_template: None,
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS + 5,
            )
            .await?;
        ensure!(rule.revision == 0);
        // Empty vectors are omitted on serialization, so this reads the legacy
        // JSON shape through the adapter's normal decoder.
        let legacy = storage
            .get_federation_rule(&rule.id)
            .await?
            .expect("legacy-shaped rule exists");
        ensure!(legacy.match_claims.audiences_any.is_empty());
        ensure!(storage.list_federation_rules(Some(&issuer.id)).await?.len() == 1);

        let upstream_id = Uuid::new_v4();
        let high_precision_cap = 9_007_199_254_740_993_i64;
        let jit_rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("rule-patch-conformance".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "jit-before".to_owned(),
                    match_claims: FederationMatchClaims {
                        email_domain: Some("example.com".to_owned()),
                        exact_claims: [("hd".to_owned(), "example.com".to_owned())].into(),
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate {
                        name_prefix: Some("before-".to_owned()),
                        name_source: cc_lb_storage_api::FederationJitNameSource::Email,
                        allowed_models: vec!["claude-sonnet-4-5".to_owned()],
                        allowed_upstreams: vec![upstream_id],
                        default_limits: vec![cc_lb_storage_api::Limit {
                            kind: cc_lb_storage_api::LimitKind::InputTokens,
                            window_secs: 3600,
                            cap_micros: high_precision_cap,
                        }],
                    }),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS + 12,
            )
            .await?;
        let patched_jit = storage
            .update_federation_rule(
                &jit_rule.id,
                0,
                FederationRuleUpdate {
                    name: Some("jit-after".to_owned()),
                    enabled: Some(false),
                    match_claims_patch: Some(cc_lb_storage_api::FederationMatchClaimsPatch {
                        groups_any: Some(vec!["eng".to_owned()]),
                        audiences_any: Some(vec![" cc-lb ".to_owned(), "cc-lb".to_owned()]),
                        ..Default::default()
                    }),
                    jit_template_patch: Some(Some(cc_lb_storage_api::FederationJitTemplatePatch {
                        name_prefix: Some(Some("after-".to_owned())),
                        name_source: Some(cc_lb_storage_api::FederationJitNameSource::EmailLocal),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
                BASE_TS + 14,
            )
            .await?
            .expect("jit rule updated");
        ensure!(patched_jit.name == "jit-after");
        ensure!(
            patched_jit
                .match_claims
                .exact_claims
                .get("hd")
                .map(String::as_str)
                == Some("example.com")
        );
        ensure!(patched_jit.match_claims.groups_any == vec!["eng"]);
        let round_trip = storage
            .get_federation_rule(&jit_rule.id)
            .await?
            .expect("patched rule exists");
        ensure!(round_trip.match_claims.audiences_any == ["cc-lb"]);
        let orphaning = storage
            .update_federation_issuer(
                &issuer.id,
                reset.revision,
                FederationIssuerUpdate {
                    audiences: Some(vec!["cc-lb-staging".to_owned()]),
                    ..Default::default()
                },
                BASE_TS + 15,
            )
            .await;
        ensure!(matches!(orphaning, Err(StorageError::Conflict { .. })));
        let tpl = patched_jit.jit_template.expect("jit template preserved");
        ensure!(tpl.name_prefix.as_deref() == Some("after-"));
        ensure!(tpl.name_source == cc_lb_storage_api::FederationJitNameSource::EmailLocal);
        ensure!(tpl.allowed_models == vec!["claude-sonnet-4-5"]);
        ensure!(tpl.allowed_upstreams == vec![upstream_id]);
        ensure!(
            tpl.default_limits.len() == 1 && tpl.default_limits[0].cap_micros == high_precision_cap
        );
        ensure!(storage.delete_federation_rule(&jit_rule.id, 1).await?);

        let updated_rule = storage
            .update_federation_rule(
                &rule.id,
                0,
                FederationRuleUpdate {
                    token_ttl_secs: Some(600),
                    ..Default::default()
                },
                BASE_TS + 15,
            )
            .await?
            .expect("rule exists");
        ensure!(updated_rule.revision == 1);
        ensure!(updated_rule.token_ttl_secs == 600);

        let stale_del = storage.delete_federation_rule(&rule.id, 0).await;
        ensure!(matches!(stale_del, Err(StorageError::Conflict { .. })));
        ensure!(storage.delete_federation_rule(&rule.id, 1).await?);
        ensure!(!storage.delete_federation_rule(&rule.id, 1).await?);

        let bad_fallback_jit = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("bad-fallback-jit".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "bad-fallback-jit".to_owned(),
                    match_claims: FederationMatchClaims {
                        sub_exact: Some("svc-123.access".to_owned()),
                        allow_fallback_subject: true,
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS + 15,
            )
            .await;
        ensure!(
            matches!(bad_fallback_jit, Err(StorageError::InvalidInput { .. })),
            "expected InvalidInput when allow_fallback_subject is used with jit_human: {bad_fallback_jit:?}"
        );

        let bad_fallback_no_sub = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("bad-fallback-no-sub".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "bad-fallback-no-sub".to_owned(),
                    match_claims: FederationMatchClaims {
                        allow_fallback_subject: true,
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::ExplicitPrincipal,
                    target_principal_id: Some(target.id),
                    jit_template: None,
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS + 16,
            )
            .await;
        ensure!(
            matches!(bad_fallback_no_sub, Err(StorageError::InvalidInput { .. })),
            "expected InvalidInput when allow_fallback_subject lacks sub_exact: {bad_fallback_no_sub:?}"
        );

        let ok_fallback_rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("ok-fallback-rule".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "ok-fallback-rule".to_owned(),
                    match_claims: FederationMatchClaims {
                        sub_exact: Some("svc-123.access".to_owned()),
                        allow_fallback_subject: true,
                        ..Default::default()
                    },
                    mapping_mode: FederationMappingMode::ExplicitPrincipal,
                    target_principal_id: Some(target.id),
                    jit_template: None,
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS + 17,
            )
            .await?;
        ensure!(ok_fallback_rule.match_claims.allow_fallback_subject);
        let patched_fallback = storage
            .update_federation_rule(
                &ok_fallback_rule.id,
                0,
                FederationRuleUpdate {
                    match_claims_patch: Some(cc_lb_storage_api::FederationMatchClaimsPatch {
                        allow_fallback_subject: Some(false),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                BASE_TS + 18,
            )
            .await?
            .expect("fallback rule updated");
        ensure!(!patched_fallback.match_claims.allow_fallback_subject);
        ensure!(storage.delete_federation_rule(&ok_fallback_rule.id, 1).await?);

        ensure!(storage.delete_federation_issuer(&issuer.id, 3).await?);
        ensure!(storage.list_federation_issuers().await?.is_empty());

        for bad_id in ["a/b", "a?b", "a#b", "a%20b", "a b", ".."] {
            let bad_issuer = storage
                .create_federation_issuer(
                    FederationIssuerCreate {
                        id: Some(bad_id.to_owned()),
                        name: "bad-id".to_owned(),
                        issuer_url: "https://bad-id.example.test".to_owned(),
                        jwks_uri: None,
                        inline_jwks: Some("{\"keys\":[]}".to_owned()),
                        proxy_header: None,
                        fallback_subject_claim: None,
                        audiences: vec!["cc-lb".to_owned()],
                        enabled: true,
                        seeded_by_config: false,
                    },
                    BASE_TS,
                )
                .await;
            ensure!(
                matches!(bad_issuer, Err(StorageError::InvalidInput { .. })),
                "expected InvalidInput for non-URL-safe issuer id {bad_id:?}, got {bad_issuer:?}"
            );
        }
        Ok(())
    })
    .await
}

fn connect_choice(default: Option<&str>, hidden: &[&str]) -> FederationConnectChoice {
    FederationConnectChoice {
        default_issuer_id: default.map(str::to_owned),
        hidden_issuer_ids: hidden.iter().map(|id| (*id).to_owned()).collect(),
    }
}

async fn connect_choice_is_revisioned_and_apart_from_issuers<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + 'static,
{
    with_conformance_fixture(backend, |storage| async move {
        let initial = storage.get_federation_connect().await?;
        ensure!(initial.choice == connect_choice(None, &[]) && initial.revision == 0);
        for id in ["a", "b", "c", "d"] {
            storage
                .create_federation_issuer(
                    FederationIssuerCreate {
                        id: Some(id.to_owned()),
                        name: id.to_owned(),
                        issuer_url: format!("https://{id}.example.test"),
                        jwks_uri: None,
                        inline_jwks: Some("{\"keys\":[]}".to_owned()),
                        proxy_header: None,
                        fallback_subject_claim: None,
                        audiences: vec!["cc-lb".to_owned()],
                        enabled: true,
                        seeded_by_config: false,
                    },
                    BASE_TS,
                )
                .await?;
        }
        let issuers = storage.list_federation_issuers().await?;
        let fingerprint = storage.federation_revision_fingerprint().await?;

        let first = connect_choice(Some("a"), &["b", "c"]);
        let change = storage.update_federation_connect(0, first.clone()).await?;
        ensure!(change.before == initial.choice);
        ensure!(change.after.choice == first && change.after.revision == 1);
        ensure!(storage.get_federation_connect().await? == change.after);

        let stale = storage
            .update_federation_connect(0, connect_choice(Some("d"), &[]))
            .await;
        ensure!(matches!(stale, Err(StorageError::Conflict { .. })));
        for (refused, field) in [
            (connect_choice(Some("b"), &["b"]), "default_issuer_id"),
            (connect_choice(Some("gone"), &[]), "default_issuer_id"),
            (connect_choice(None, &["a", "gone"]), "hidden_issuer_ids"),
            (connect_choice(None, &["a\0"]), "hidden_issuer_ids"),
        ] {
            let result = storage.update_federation_connect(1, refused).await;
            ensure!(
                matches!(&result, Err(StorageError::InvalidInput { field: at, .. }) if at == field),
                "{result:?}"
            );
        }
        ensure!(storage.get_federation_connect().await? == change.after);

        // Of writers that saw the same revision one wins, whole.
        let mut writers = JoinSet::new();
        for id in ["a", "b", "c", "d", "a", "b", "c", "d"] {
            let storage = Arc::clone(&storage);
            let hidden = if id == "a" { "b" } else { "a" };
            writers.spawn(async move {
                storage
                    .update_federation_connect(1, connect_choice(Some(id), &[hidden]))
                    .await
            });
        }
        let mut won = Vec::new();
        while let Some(result) = writers.join_next().await {
            match result? {
                Ok(change) => won.push(change.after),
                Err(StorageError::Conflict { .. }) => {}
                Err(error) => return Err(error.into()),
            }
        }
        ensure!(won.len() == 1 && won[0].revision == 2);
        ensure!(storage.get_federation_connect().await? == won[0]);

        // Nothing above was a change to an issuer or to sign-in.
        ensure!(storage.list_federation_issuers().await? == issuers);
        ensure!(storage.federation_revision_fingerprint().await? == fingerprint);

        // A deleted issuer leaves the choice, which counts as a change of it.
        storage.update_federation_connect(2, first).await?;
        ensure!(storage.delete_federation_issuer("d", 0).await?);
        ensure!(storage.get_federation_connect().await?.revision == 3);
        ensure!(storage.delete_federation_issuer("b", 7).await.is_err());
        ensure!(storage.get_federation_connect().await?.revision == 3);
        ensure!(storage.delete_federation_issuer("b", 0).await?);
        let left = storage.get_federation_connect().await?;
        ensure!(left.choice == connect_choice(Some("a"), &["c"]) && left.revision == 4);
        ensure!(storage.delete_federation_issuer("a", 0).await?);
        let left = storage.get_federation_connect().await?;
        ensure!(left.choice == connect_choice(None, &["c"]) && left.revision == 5);

        // Deletes and writes that meet neither deadlock nor leave a stray id.
        for round in 0..10 {
            let id = format!("race-{round}");
            storage
                .create_federation_issuer(
                    FederationIssuerCreate {
                        id: Some(id.clone()),
                        name: id.clone(),
                        issuer_url: format!("https://{id}.example.test"),
                        jwks_uri: None,
                        inline_jwks: Some("{\"keys\":[]}".to_owned()),
                        proxy_header: None,
                        fallback_subject_claim: None,
                        audiences: vec!["cc-lb".to_owned()],
                        enabled: true,
                        seeded_by_config: false,
                    },
                    BASE_TS,
                )
                .await?;
            let revision = storage.get_federation_connect().await?.revision;
            let (written, deleted) = tokio::join!(
                storage.update_federation_connect(revision, connect_choice(Some(&id), &["c"])),
                storage.delete_federation_issuer(&id, 0),
            );
            ensure!(deleted?);
            ensure!(matches!(
                written,
                Ok(_) | Err(StorageError::InvalidInput { .. })
            ));
            ensure!(storage.get_federation_connect().await?.choice == connect_choice(None, &["c"]));
        }
        Ok(())
    })
    .await
}

async fn delete_issuer_with_rules_is_restricted<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore,
{
    with_conformance_fixture(backend, |storage| async move {
        let issuer = storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("restricted-issuer".to_owned()),
                    name: "restricted-issuer".to_owned(),
                    issuer_url: "https://issuer.example.test".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;

        let rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: None,
                    issuer_id: issuer.id.clone(),
                    name: "jit-users".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;

        let delete_res = storage.delete_federation_issuer(&issuer.id, 0).await;
        ensure!(
            matches!(delete_res, Err(StorageError::Conflict { .. })),
            "deleting issuer with live rules must return Conflict, got {delete_res:?}"
        );

        ensure!(storage.delete_federation_rule(&rule.id, 0).await?);
        ensure!(storage.delete_federation_issuer(&issuer.id, 0).await?);
        Ok(())
    })
    .await
}

async fn jit_principal_inherits_default_plugin_chains<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore + PluginRegistryStore,
{
    with_conformance_fixture(backend, |storage| async move {
        let issuer = storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("jit-default-plugins".to_owned()),
                    name: "jit-default-plugins".to_owned(),
                    issuer_url: "https://jit-plugins.example.test".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;
        let rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("jit-default-plugins-rule".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "jit-default-plugins-rule".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;
        let (custom_router, _) = storage
            .persist_wasm_upload(
                WasmBlob {
                    sha256: [189; 32],
                    bytes: vec![189; 16],
                    size_bytes: 16,
                },
                WasmRegistryEntryInput {
                    name: "jit-custom-router".to_owned(),
                    version: None,
                    original_filename: "jit-custom-router.wasm".to_owned(),
                    label: None,
                    uploaded_at_unix_secs: BASE_TS,
                    uploaded_by_admin_id: Uuid::nil(),
                    description: "test".to_owned(),
                    usage: "test".to_owned(),
                    hook_metadata: Default::default(),
                    supported_slots: vec![PluginSlotKind::Router, PluginSlotKind::Shape],
                },
            )
            .await?;
        let router_entry = storage
            .insert_default_principal_chain_entry(DefaultPrincipalPluginChainEntryInput {
                slot: PluginSlotKind::Router,
                order: sparse_order::STEP,
                wasm_registry_id: custom_router.id,
                config: json!({ "source": "jit" }),
            })
            .await?;
        let shape_entry = storage
            .insert_default_principal_chain_entry(DefaultPrincipalPluginChainEntryInput {
                slot: PluginSlotKind::Shape,
                order: sparse_order::STEP,
                wasm_registry_id: custom_router.id,
                config: json!({ "shape": true }),
            })
            .await?;

        let outcome = storage
            .ensure_or_get_jit_principal_identity(
                "https://jit-plugins.example.test",
                "jit-user-1",
                &issuer.id,
                &rule.id,
                Some("jit-user-1@example.test"),
                PrincipalCreate {
                    name: "fed-jit-user-1".to_owned(),
                    kind: PrincipalKind::Human,
                    allowed_models: vec![],
                    allowed_upstreams: vec![],
                    default_limits: vec![],
                    cache_keepalive: None,
                    openai_oauth_compat: None,
                },
                BASE_TS + 1,
            )
            .await?;
        ensure!(outcome.created_new);

        let router_chain = storage
            .list_chain_for_principal(outcome.principal.id, PluginSlotKind::Router)
            .await?;
        ensure!(
            router_chain.iter().any(|entry| {
                entry.wasm_registry_id == custom_router.id
                    && entry.config == json!({ "source": "jit" })
            }),
            "JIT principal must inherit default router plugin chain"
        );
        let shape_chain = storage
            .list_chain_for_principal(outcome.principal.id, PluginSlotKind::Shape)
            .await?;
        ensure!(
            shape_chain.len() == 1
                && shape_chain[0].wasm_registry_id == custom_router.id
                && shape_chain[0].config == json!({ "shape": true }),
            "JIT principal must inherit default shape plugin chain"
        );

        storage
            .delete_default_principal_chain_entry(router_entry.id, router_entry.revision)
            .await?;
        storage
            .delete_default_principal_chain_entry(shape_entry.id, shape_entry.revision)
            .await?;
        Ok(())
    })
    .await
}

async fn external_identity_cross_authority_isolation<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore,
{
    with_conformance_fixture(backend, |storage| async move {
        let alice = PrincipalStore::create(
            &*storage,
            PrincipalCreate {
                name: "alice".to_owned(),
                kind: PrincipalKind::Human,
                allowed_models: vec![],
                allowed_upstreams: vec![],
                default_limits: vec![],
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            BASE_TS,
        )
        .await?;
        let bob = PrincipalStore::create(
            &*storage,
            PrincipalCreate {
                name: "bob".to_owned(),
                kind: PrincipalKind::Human,
                allowed_models: vec![],
                allowed_upstreams: vec![],
                default_limits: vec![],
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            BASE_TS,
        )
        .await?;

        // Same external subject across two distinct authorities must remain isolated.
        let id_a = storage
            .bind_external_identity(
                "https://issuer-a.example",
                "user-123",
                alice.id,
                None,
                None,
                Some("alice@a.example"),
                BASE_TS,
            )
            .await?;
        let id_b = storage
            .bind_external_identity(
                "https://issuer-b.example",
                "user-123",
                bob.id,
                None,
                None,
                Some("bob@b.example"),
                BASE_TS,
            )
            .await?;

        ensure!(id_a.principal_id == alice.id);
        ensure!(id_b.principal_id == bob.id);
        ensure!(
            storage
                .get_external_identity("https://issuer-a.example", "user-123")
                .await?
                .map(|r| r.principal_id)
                == Some(alice.id)
        );
        ensure!(
            storage
                .get_external_identity("https://issuer-b.example", "user-123")
                .await?
                .map(|r| r.principal_id)
                == Some(bob.id)
        );

        let dup = storage
            .bind_external_identity(
                "https://issuer-a.example",
                "user-123",
                bob.id,
                None,
                None,
                None,
                BASE_TS + 1,
            )
            .await;
        ensure!(matches!(dup, Err(StorageError::Conflict { .. })));

        ensure!(storage.list_external_identities(10, 0).await?.len() == 2);
        let deleted = storage.delete_external_identity(id_a.id).await?;
        ensure!(deleted.as_ref().is_some_and(|rec| rec.id == id_a.id));
        ensure!(storage.delete_external_identity(id_a.id).await?.is_none());
        ensure!(storage.list_external_identities(10, 0).await?.len() == 1);
        Ok(())
    })
    .await
}

async fn jit_identity_concurrent_race_and_non_resurrection<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + PrincipalStore + 'static,
{
    with_conformance_fixture(backend, |storage| async move {
        let issuer = storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("race-issuer".to_owned()),
                    name: "race-issuer".to_owned(),
                    issuer_url: "https://race.example".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;
        let rule = storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("race-rule".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "jit".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;

        let mut join_set = JoinSet::new();
        for _ in 0..16 {
            let storage = Arc::clone(&storage);
            let authority = issuer.issuer_url.clone();
            let issuer_id = issuer.id.clone();
            let rule_id = rule.id.clone();
            join_set.spawn(async move {
                storage
                    .ensure_or_get_jit_principal_identity(
                        &authority,
                        "sub-concurrent",
                        &issuer_id,
                        &rule_id,
                        Some("race@example.com"),
                        PrincipalCreate {
                            name: "race-user".to_owned(),
                            kind: PrincipalKind::Human,
                            allowed_models: vec!["claude-sonnet-4-5".to_owned()],
                            allowed_upstreams: vec![],
                            default_limits: vec![],
                            cache_keepalive: None,
                            openai_oauth_compat: None,
                        },
                        BASE_TS + 10,
                    )
                    .await
            });
        }

        let mut outcomes = Vec::new();
        while let Some(res) = join_set.join_next().await {
            outcomes.push(res??);
        }
        ensure!(outcomes.len() == 16);
        let created_count = outcomes.iter().filter(|o| o.created_new).count();
        ensure!(
            created_count == 1,
            "expected 1 creator, got {created_count}"
        );
        let principal_id = outcomes[0].principal.id;
        ensure!(outcomes.iter().all(|o| o.principal.id == principal_id));
        ensure!(PrincipalStore::count(&*storage, true).await? == 1);

        // Disabling the provisioned principal must NOT be silently re-enabled on re-auth.
        let disabled = PrincipalStore::set_enabled(&*storage, principal_id, 0, false, BASE_TS + 20)
            .await?
            .expect("principal exists");
        ensure!(!disabled.enabled);

        let after_disable = storage
            .ensure_or_get_jit_principal_identity(
                &issuer.issuer_url,
                "sub-concurrent",
                &issuer.id,
                &rule.id,
                Some("race@example.com"),
                PrincipalCreate {
                    name: "race-user".to_owned(),
                    kind: PrincipalKind::Human,
                    allowed_models: vec![],
                    allowed_upstreams: vec![],
                    default_limits: vec![],
                    cache_keepalive: None,
                    openai_oauth_compat: None,
                },
                BASE_TS + 30,
            )
            .await?;
        ensure!(!after_disable.created_new);
        ensure!(!after_disable.principal.enabled);
        ensure!(after_disable.identity.last_seen_unix_secs == BASE_TS + 30);

        // Soft-deleting the principal must cause PrincipalNotFound rather than resurrection.
        PrincipalStore::soft_delete(&*storage, principal_id, disabled.revision, BASE_TS + 40)
            .await?;
        let after_delete = storage
            .ensure_or_get_jit_principal_identity(
                &issuer.issuer_url,
                "sub-concurrent",
                &issuer.id,
                &rule.id,
                None,
                PrincipalCreate {
                    name: "race-user".to_owned(),
                    kind: PrincipalKind::Human,
                    allowed_models: vec![],
                    allowed_upstreams: vec![],
                    default_limits: vec![],
                    cache_keepalive: None,
                    openai_oauth_compat: None,
                },
                BASE_TS + 50,
            )
            .await;
        ensure!(matches!(
            after_delete,
            Err(StorageError::PrincipalNotFound { .. })
        ));
        Ok(())
    })
    .await
}

async fn signing_key_bootstrap_rotate_and_retire<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore + 'static,
{
    with_conformance_fixture(backend, |storage| async move {
        let mut join_set = JoinSet::new();
        for idx in 0..8 {
            let storage = Arc::clone(&storage);
            join_set.spawn(async move {
                storage
                    .get_or_init_active_signing_key(
                        FederationSigningKeyCreate {
                            kid: format!("kid-{idx}"),
                            algorithm: "EdDSA".to_owned(),
                            public_key_b64: format!("pub-{idx}"),
                            private_key_ciphertext: format!("enc-{idx}"),
                        },
                        BASE_TS,
                    )
                    .await
            });
        }
        let mut initialized = Vec::new();
        while let Some(res) = join_set.join_next().await {
            initialized.push(res??);
        }
        let first_kid = initialized[0].kid.clone();
        ensure!(initialized.iter().all(|k| k.kid == first_kid));
        ensure!(initialized[0].status == SigningKeyStatus::Active);

        // Active key cannot be retired directly.
        let retire_active = storage
            .retire_federation_signing_key(&first_kid, BASE_TS + 10)
            .await;
        ensure!(matches!(retire_active, Err(StorageError::Conflict { .. })));

        // Rotate: first becomes verify_only, next becomes active.
        let rotated = storage
            .rotate_federation_signing_key(
                FederationSigningKeyCreate {
                    kid: format!("kid-rotated-{}", Uuid::new_v4().simple()),
                    algorithm: "EdDSA".to_owned(),
                    public_key_b64: "pub-next".to_owned(),
                    private_key_ciphertext: "enc-next".to_owned(),
                },
                BASE_TS + 20,
            )
            .await?;
        ensure!(rotated.status == SigningKeyStatus::Active);

        let keys = storage.list_federation_signing_keys().await?;
        let old = keys.iter().find(|k| k.kid == first_kid).expect("old key");
        ensure!(old.status == SigningKeyStatus::VerifyOnly);
        ensure!(old.rotated_at_unix_secs == Some(BASE_TS + 20));

        // Now old verify_only key can be retired.
        let retired = storage
            .retire_federation_signing_key(&first_kid, BASE_TS + 30)
            .await?
            .expect("key exists");
        ensure!(retired.status == SigningKeyStatus::Retired);
        ensure!(retired.retired_at_unix_secs == Some(BASE_TS + 30));

        ensure!(
            storage
                .retire_federation_signing_key("nonexistent-kid", BASE_TS + 40)
                .await?
                .is_none()
        );
        Ok(())
    })
    .await
}

async fn revision_fingerprint_tracks_mutations<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
    B::Storage: FederationStore,
{
    with_conformance_fixture(backend, |storage| async move {
        let fp0 = storage.federation_revision_fingerprint().await?;
        ensure!(fp0 == storage.federation_revision_fingerprint().await?);

        let issuer = storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("fp-issuer".to_owned()),
                    name: "fp-issuer".to_owned(),
                    issuer_url: "https://fp.example".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                BASE_TS,
            )
            .await?;
        let fp1 = storage.federation_revision_fingerprint().await?;
        ensure!(fp1 != fp0);

        storage
            .update_federation_issuer(
                &issuer.id,
                0,
                FederationIssuerUpdate {
                    enabled: Some(false),
                    ..Default::default()
                },
                BASE_TS + 1,
            )
            .await?;
        let fp2 = storage.federation_revision_fingerprint().await?;
        ensure!(fp2 != fp1);

        storage
            .get_or_init_active_signing_key(
                FederationSigningKeyCreate {
                    kid: "fp-kid-1".to_owned(),
                    algorithm: "EdDSA".to_owned(),
                    public_key_b64: "pub".to_owned(),
                    private_key_ciphertext: "enc".to_owned(),
                },
                BASE_TS + 2,
            )
            .await?;
        let fp3 = storage.federation_revision_fingerprint().await?;
        ensure!(fp3 != fp2);
        Ok(())
    })
    .await
}
