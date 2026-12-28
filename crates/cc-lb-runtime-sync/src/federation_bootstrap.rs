use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::{AeadError, AeadService};
use cc_lb_config::{
    FederationConfig, FederationJitNameSourceConfig, FederationJitTemplateConfig,
    FederationLimitConfig, FederationMappingModeConfig, FederationMatchClaimsConfig,
};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::{
    FederationIssuerCreate, FederationJitNameSource, FederationJitTemplate, FederationMappingMode,
    FederationMatchClaims, FederationRuleCreate, PrincipalStore, Storage, StorageError,
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub fn signing_key_aad(kid: &str) -> Vec<u8> {
    format!("cc-lb:federation-signing-key:v1:{kid}").into_bytes()
}

pub fn encrypt_signing_key_pkcs8(
    aead: &AeadService,
    kid: &str,
    pkcs8_bytes: &[u8],
) -> Result<String, AeadError> {
    let encrypted = aead.encrypt(pkcs8_bytes, &signing_key_aad(kid))?;
    Ok(URL_SAFE_NO_PAD.encode(encrypted))
}

pub fn decrypt_signing_key_pkcs8_bytes(
    aead: &AeadService,
    kid: &str,
    ciphertext_b64: &str,
) -> Result<Zeroizing<Vec<u8>>, &'static str> {
    let raw_cipher = URL_SAFE_NO_PAD
        .decode(ciphertext_b64)
        .map_err(|_| "invalid ciphertext base64 encoding")?;
    let pkcs8 = aead
        .decrypt(&raw_cipher, &signing_key_aad(kid))
        .map_err(|_| "signing key AEAD decryption failed")?;
    Ok(Zeroizing::new(pkcs8))
}

fn record_issuer_alias(
    issuer_aliases: &mut HashMap<String, String>,
    ambiguous_aliases: &mut HashSet<String>,
    alias: String,
    target_id: String,
) {
    if let Some(existing) = issuer_aliases.get(&alias) {
        if existing != &target_id {
            ambiguous_aliases.insert(alias);
        }
        return;
    }
    issuer_aliases.insert(alias, target_id);
}

pub async fn bootstrap_federation_config(
    storage: &dyn Storage,
    cfg: &FederationConfig,
    now_unix_secs: u64,
) -> Result<(), String> {
    let mut issuer_aliases: HashMap<String, String> = HashMap::new();
    let mut ambiguous_aliases: HashSet<String> = HashSet::new();

    for issuer in &cfg.issuers {
        let existing_by_id = match issuer.id.as_deref() {
            Some(id) => storage
                .get_federation_issuer(id)
                .await
                .map_err(|e| format!("lookup federation issuer {id}: {e}"))?,
            None => None,
        };
        let existing_by_url = storage
            .get_federation_issuer_by_url(&issuer.issuer_url)
            .await
            .map_err(|e| format!("lookup federation issuer by url {}: {e}", issuer.issuer_url))?;

        match (existing_by_id, existing_by_url) {
            (Some(by_id), Some(by_url)) if by_id.id != by_url.id => {
                return Err(format!(
                    "federation issuer '{}' conflicts with persisted issuers: id '{}' matches '{}' while issuer_url '{}' matches '{}'",
                    issuer.name, by_id.id, by_id.issuer_url, issuer.issuer_url, by_url.id
                ));
            }
            (Some(existing), _) | (None, Some(existing)) => {
                if let Some(id) = issuer.id.as_ref() {
                    record_issuer_alias(
                        &mut issuer_aliases,
                        &mut ambiguous_aliases,
                        id.clone(),
                        existing.id.clone(),
                    );
                }
                record_issuer_alias(
                    &mut issuer_aliases,
                    &mut ambiguous_aliases,
                    issuer.name.clone(),
                    existing.id,
                );
                continue;
            }
            (None, None) => {}
        }

        let create = FederationIssuerCreate {
            id: issuer.id.clone(),
            name: issuer.name.clone(),
            issuer_url: issuer.issuer_url.clone(),
            jwks_uri: issuer.jwks_uri.clone(),
            inline_jwks: issuer.inline_jwks.clone(),
            proxy_header: issuer.proxy_header.clone(),
            fallback_subject_claim: issuer.fallback_subject_claim.clone(),
            audiences: issuer.audiences.clone(),
            enabled: issuer.enabled,
            seeded_by_config: true,
        };
        match storage
            .create_federation_issuer(create, now_unix_secs)
            .await
        {
            Ok(created) => {
                if let Some(id) = issuer.id.as_ref() {
                    record_issuer_alias(
                        &mut issuer_aliases,
                        &mut ambiguous_aliases,
                        id.clone(),
                        created.id.clone(),
                    );
                }
                record_issuer_alias(
                    &mut issuer_aliases,
                    &mut ambiguous_aliases,
                    issuer.name.clone(),
                    created.id,
                );
            }
            Err(StorageError::Conflict { message }) => {
                let existing_by_id = match issuer.id.as_deref() {
                    Some(id) => storage
                        .get_federation_issuer(id)
                        .await
                        .map_err(|e| format!("reload conflicted federation issuer {id}: {e}"))?,
                    None => None,
                };
                let existing_by_url = storage
                    .get_federation_issuer_by_url(&issuer.issuer_url)
                    .await
                    .map_err(|e| format!("reload conflicted federation issuer: {e}"))?;
                match (existing_by_id, existing_by_url) {
                    (Some(by_id), Some(by_url)) if by_id.id != by_url.id => {
                        return Err(format!(
                            "federation issuer '{}' conflicts with persisted issuers: id '{}' matches '{}' while issuer_url '{}' matches '{}'",
                            issuer.name, by_id.id, by_id.issuer_url, issuer.issuer_url, by_url.id
                        ));
                    }
                    (Some(existing), _) | (None, Some(existing)) => {
                        if let Some(id) = issuer.id.as_ref() {
                            record_issuer_alias(
                                &mut issuer_aliases,
                                &mut ambiguous_aliases,
                                id.clone(),
                                existing.id.clone(),
                            );
                        }
                        record_issuer_alias(
                            &mut issuer_aliases,
                            &mut ambiguous_aliases,
                            issuer.name.clone(),
                            existing.id,
                        );
                    }
                    (None, None) => {
                        let existing_by_name = storage
                            .list_federation_issuers()
                            .await
                            .map_err(|e| {
                                format!("reload conflicted federation issuer by name: {e}")
                            })?
                            .into_iter()
                            .find(|candidate| candidate.name == issuer.name);
                        if let Some(conflict_issuer) = existing_by_name {
                            return Err(format!(
                                "federation issuer '{}' (id={}, url={}) conflicts with persisted issuer '{}' (id={}, url={}) on name",
                                issuer.name,
                                issuer.id.as_deref().unwrap_or("<auto>"),
                                issuer.issuer_url,
                                conflict_issuer.name,
                                conflict_issuer.id,
                                conflict_issuer.issuer_url,
                            ));
                        }
                        return Err(format!(
                            "bootstrap federation issuer '{}': {message}",
                            issuer.name
                        ));
                    }
                }
            }
            Err(err) => {
                return Err(format!(
                    "bootstrap federation issuer '{}': {err}",
                    issuer.name
                ));
            }
        }
    }

    if !cfg.rules.is_empty() {
        let persisted_issuers = storage
            .list_federation_issuers()
            .await
            .map_err(|e| format!("list federation issuers: {e}"))?;
        for persisted in persisted_issuers {
            record_issuer_alias(
                &mut issuer_aliases,
                &mut ambiguous_aliases,
                persisted.id.clone(),
                persisted.id.clone(),
            );
            record_issuer_alias(
                &mut issuer_aliases,
                &mut ambiguous_aliases,
                persisted.name,
                persisted.id,
            );
        }
    }

    let mut resolved_rule_issuers = Vec::with_capacity(cfg.rules.len());
    for rule in &cfg.rules {
        if ambiguous_aliases.contains(&rule.issuer_id) {
            return Err(format!(
                "bootstrap federation rule '{}': issuer reference '{}' is ambiguous across multiple issuers",
                rule.name, rule.issuer_id
            ));
        }
        let resolved_issuer_id = if let Some(mapped) = issuer_aliases.get(&rule.issuer_id) {
            mapped.clone()
        } else {
            return Err(format!(
                "bootstrap federation rule '{}': issuer '{}' not found",
                rule.name, rule.issuer_id
            ));
        };
        resolved_rule_issuers.push(resolved_issuer_id);
    }

    for (rule, resolved_issuer_id) in cfg.rules.iter().zip(resolved_rule_issuers) {
        if let Some(id) = rule.id.as_deref()
            && let Some(existing) = storage
                .get_federation_rule(id)
                .await
                .map_err(|e| format!("lookup federation rule {id}: {e}"))?
        {
            if existing.issuer_id != resolved_issuer_id {
                return Err(format!(
                    "bootstrap federation rule '{}' (id={}, issuer_id={}) conflicts with persisted rule '{}' (issuer_id={})",
                    rule.name, id, resolved_issuer_id, existing.name, existing.issuer_id
                ));
            }
            continue;
        }
        let existing_for_issuer = storage
            .list_federation_rules(Some(&resolved_issuer_id))
            .await
            .map_err(|e| format!("list federation rules for {resolved_issuer_id}: {e}"))?;
        if existing_for_issuer.iter().any(|r| r.name == rule.name) {
            continue;
        }

        let target_principal_id = match (
            rule.target_principal_id.as_deref(),
            rule.target_principal_name.as_deref(),
        ) {
            (Some(raw_id), opt_name) => {
                let parsed = Uuid::parse_str(raw_id).map_err(|err| {
                    format!(
                        "bootstrap federation rule '{}': invalid target_principal_id: {err}",
                        rule.name
                    )
                })?;
                if let Some(name) = opt_name {
                    let principal = PrincipalStore::get_by_name(storage, name)
                        .await
                        .map_err(|e| format!("lookup principal '{name}': {e}"))?
                        .ok_or_else(|| {
                            format!(
                                "bootstrap federation rule '{}': target principal '{name}' not found",
                                rule.name
                            )
                        })?;
                    if principal.id != parsed {
                        return Err(format!(
                            "bootstrap federation rule '{}': target_principal_id '{parsed}' conflicts with target_principal_name '{name}' ('{}')",
                            rule.name, principal.id
                        ));
                    }
                }
                Some(parsed)
            }
            (None, Some(name)) => {
                let principal = PrincipalStore::get_by_name(storage, name)
                    .await
                    .map_err(|e| format!("lookup principal '{name}': {e}"))?
                    .ok_or_else(|| {
                        format!(
                            "bootstrap federation rule '{}': target principal '{name}' not found",
                            rule.name
                        )
                    })?;
                Some(principal.id)
            }
            (None, None) => None,
        };

        let jit_template = rule
            .jit_template
            .as_ref()
            .map(convert_jit_template)
            .transpose()?;

        let create = FederationRuleCreate {
            id: rule.id.clone(),
            issuer_id: resolved_issuer_id,
            name: rule.name.clone(),
            match_claims: convert_match_claims(&rule.match_claims),
            mapping_mode: match rule.mapping_mode {
                FederationMappingModeConfig::ExplicitPrincipal => {
                    FederationMappingMode::ExplicitPrincipal
                }
                FederationMappingModeConfig::JitHuman => FederationMappingMode::JitHuman,
            },
            target_principal_id,
            jit_template,
            token_ttl_secs: rule.token_ttl_secs,
            enabled: rule.enabled,
            seeded_by_config: true,
        };

        match storage.create_federation_rule(create, now_unix_secs).await {
            Ok(_) | Err(StorageError::Conflict { .. }) => {}
            Err(err) => {
                return Err(format!("bootstrap federation rule '{}': {err}", rule.name));
            }
        }
    }

    Ok(())
}

fn convert_match_claims(cfg: &FederationMatchClaimsConfig) -> FederationMatchClaims {
    FederationMatchClaims {
        sub_exact: cfg.sub_exact.clone(),
        sub_prefix: cfg.sub_prefix.clone(),
        email: cfg.email.clone(),
        email_domain: cfg.email_domain.clone(),
        groups_any: cfg.groups_any.clone(),
        audiences_any: cfg.audiences_any.clone(),
        exact_claims: cfg.exact_claims.clone(),
        allow_unverified_email: cfg.allow_unverified_email,
        allow_fallback_subject: cfg.allow_fallback_subject,
    }
}

fn convert_jit_template(
    cfg: &FederationJitTemplateConfig,
) -> Result<FederationJitTemplate, String> {
    let mut allowed_upstreams = Vec::with_capacity(cfg.allowed_upstreams.len());
    for raw in &cfg.allowed_upstreams {
        let id = Uuid::parse_str(raw)
            .map_err(|err| format!("invalid allowed_upstreams uuid '{raw}': {err}"))?;
        allowed_upstreams.push(id);
    }
    let mut default_limits = Vec::with_capacity(cfg.default_limits.len());
    for limit in &cfg.default_limits {
        default_limits.push(convert_limit(limit)?);
    }
    let name_source = match cfg.name_source {
        FederationJitNameSourceConfig::Email => FederationJitNameSource::Email,
        FederationJitNameSourceConfig::EmailLocal => FederationJitNameSource::EmailLocal,
        FederationJitNameSourceConfig::Sub => FederationJitNameSource::Sub,
    };
    Ok(FederationJitTemplate {
        name_prefix: cfg.name_prefix.clone(),
        name_source,
        allowed_models: cfg.allowed_models.clone(),
        allowed_upstreams,
        default_limits,
    })
}

fn convert_limit(cfg: &FederationLimitConfig) -> Result<Limit, String> {
    let kind = match cfg.kind.as_str() {
        "requests" => LimitKind::Requests,
        "input_tokens" => LimitKind::InputTokens,
        "output_tokens" => LimitKind::OutputTokens,
        "total_tokens" => LimitKind::TotalTokens,
        "cost_usd" => LimitKind::CostUsd,
        "concurrent" => LimitKind::Concurrent,
        other => return Err(format!("invalid federation limit kind '{other}'")),
    };
    Ok(Limit {
        kind,
        window_secs: cfg.window_secs,
        cap_micros: cfg.cap_micros,
    })
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use cc_lb_clock::SystemClock;
    use cc_lb_config::{
        FederationConfig, FederationIssuerBootstrapConfig, FederationJitTemplateConfig,
        FederationMappingModeConfig, FederationMatchClaimsConfig, FederationRuleBootstrapConfig,
    };
    use cc_lb_storage_api::{FederationStore, MetaStore};
    use std::sync::Arc;

    async fn open_test_sqlite(dir: &tempfile::TempDir) -> cc_lb_storage_sqlite::SqliteStorage {
        let db_path = dir.path().join("db.sqlite");
        let url = format!("sqlite://{}?mode=rwc", db_path.display());
        let storage = cc_lb_storage_sqlite::open_sqlite(&url, Arc::new(SystemClock))
            .await
            .unwrap();
        storage.initialize().await.unwrap();
        storage
    }

    #[tokio::test]
    async fn restart_keeps_the_connect_choice() {
        use cc_lb_storage_api::FederationConnectChoice;

        let dir = tempfile::tempdir().unwrap();
        let seeded = |id: &str| FederationIssuerBootstrapConfig {
            id: Some(id.to_owned()),
            name: id.to_owned(),
            issuer_url: format!("https://{id}.example.com"),
            jwks_uri: None,
            inline_jwks: Some("{\"keys\":[]}".to_owned()),
            proxy_header: None,
            fallback_subject_claim: None,
            audiences: vec!["cc-lb".to_owned()],
            enabled: true,
        };
        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: vec![seeded("one"), seeded("two")],
            rules: Vec::new(),
        };
        let storage = open_test_sqlite(&dir).await;
        bootstrap_federation_config(&storage, &cfg, 1_700_000_000)
            .await
            .unwrap();
        let choice = FederationConnectChoice {
            default_issuer_id: Some("two".to_owned()),
            hidden_issuer_ids: ["one".to_owned()].into(),
        };
        storage
            .update_federation_connect(0, choice.clone())
            .await
            .unwrap();
        storage.pool().close().await;

        let reopened = open_test_sqlite(&dir).await;
        bootstrap_federation_config(&reopened, &cfg, 1_700_000_010)
            .await
            .unwrap();
        let kept = reopened.get_federation_connect().await.unwrap();
        assert_eq!(kept.choice, choice);
        assert_eq!(kept.revision, 1);
    }

    #[tokio::test]
    async fn bootstrap_rejects_ambiguous_issuer_name_and_persisted_id_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        // Pre-existing persisted issuer with id = "shared-alias".
        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("shared-alias".to_owned()),
                    name: "preexisting".to_owned(),
                    issuer_url: "https://existing.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        // Configured issuer has a different id ("other-id") but name == "shared-alias",
        // and the rule references "shared-alias". Bootstrap must fail closed before seeding rules.
        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: vec![FederationIssuerBootstrapConfig {
                id: Some("other-id".to_owned()),
                name: "shared-alias".to_owned(),
                issuer_url: "https://other.example.com".to_owned(),
                jwks_uri: None,
                inline_jwks: Some("{\"keys\":[]}".to_owned()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["cc-lb".to_owned()],
                enabled: true,
            }],
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("rule-1".to_owned()),
                issuer_id: "shared-alias".to_owned(),
                name: "ambiguous-rule".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::JitHuman,
                target_principal_id: None,
                target_principal_name: None,
                jit_template: Some(FederationJitTemplateConfig::default()),
                token_ttl_secs: 900,
                enabled: true,
            }],
        };

        let err = bootstrap_federation_config(&storage, &cfg, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(err.contains("ambiguous"), "unexpected error: {err}");
        assert!(
            storage
                .list_federation_rules(None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn bootstrap_rejects_cross_issuer_name_and_id_collision_in_config() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: vec![
                FederationIssuerBootstrapConfig {
                    id: Some("issuer-a".to_owned()),
                    name: "shared-name".to_owned(),
                    issuer_url: "https://a.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                },
                FederationIssuerBootstrapConfig {
                    id: Some("shared-name".to_owned()),
                    name: "issuer-b".to_owned(),
                    issuer_url: "https://b.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                },
            ],
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("rule-1".to_owned()),
                issuer_id: "shared-name".to_owned(),
                name: "ambiguous-rule".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::JitHuman,
                target_principal_id: None,
                target_principal_name: None,
                jit_template: Some(FederationJitTemplateConfig::default()),
                token_ttl_secs: 900,
                enabled: true,
            }],
        };

        let err = bootstrap_federation_config(&storage, &cfg, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(err.contains("ambiguous"), "unexpected error: {err}");
        assert!(
            storage
                .list_federation_rules(None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn bootstrap_rejects_conflicting_persisted_issuer_id_and_url_matches() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("issuer-id-owner".to_owned()),
                    name: "Issuer One".to_owned(),
                    issuer_url: "https://one.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();
        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("issuer-url-owner".to_owned()),
                    name: "Issuer Two".to_owned(),
                    issuer_url: "https://two.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: vec![FederationIssuerBootstrapConfig {
                id: Some("issuer-id-owner".to_owned()),
                name: "Issuer Conflict".to_owned(),
                issuer_url: "https://two.example.com".to_owned(),
                jwks_uri: None,
                inline_jwks: Some("{\"keys\":[]}".to_owned()),
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: vec!["cc-lb".to_owned()],
                enabled: true,
            }],
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("rule-conflict".to_owned()),
                issuer_id: "issuer-id-owner".to_owned(),
                name: "conflict-rule".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::JitHuman,
                target_principal_id: None,
                target_principal_name: None,
                jit_template: Some(FederationJitTemplateConfig::default()),
                token_ttl_secs: 900,
                enabled: true,
            }],
        };

        let err = bootstrap_federation_config(&storage, &cfg, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(
            err.contains("conflicts with persisted issuers"),
            "unexpected error: {err}"
        );
        assert!(
            storage
                .list_federation_rules(None)
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn bootstrap_fails_closed_on_issuer_name_only_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("issuer-a".to_owned()),
                    name: "corp".to_owned(),
                    issuer_url: "https://idp-a.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: vec![FederationIssuerBootstrapConfig {
                id: Some("issuer-b".to_owned()),
                name: "corp".to_owned(),
                issuer_url: "https://idp-b.example.com".to_owned(),
                jwks_uri: None,
                inline_jwks: Some("{\"keys\":[]}".to_owned()),
                proxy_header: Some("x-corp-jwt".to_owned()),
                fallback_subject_claim: None,
                audiences: vec!["cc-lb".to_owned()],
                enabled: true,
            }],
            rules: Vec::new(),
        };

        let err = bootstrap_federation_config(&storage, &cfg, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(err.contains("conflicts with persisted issuer"), "{err}");
    }

    #[tokio::test]
    async fn bootstrap_indexes_persisted_issuer_names_when_config_issuers_empty() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("persisted-id".to_owned()),
                    name: "corp-alias".to_owned(),
                    issuer_url: "https://idp.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        let cfg = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: Vec::new(),
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("rule-by-name".to_owned()),
                issuer_id: "corp-alias".to_owned(),
                name: "rule-by-name".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::JitHuman,
                target_principal_id: None,
                target_principal_name: None,
                jit_template: Some(FederationJitTemplateConfig::default()),
                token_ttl_secs: 900,
                enabled: true,
            }],
        };

        bootstrap_federation_config(&storage, &cfg, 1_700_000_010)
            .await
            .expect("rule referencing persisted issuer name must succeed");
        let rules = storage
            .list_federation_rules(Some("persisted-id"))
            .await
            .unwrap();
        assert_eq!(rules.len(), 1);
    }

    #[tokio::test]
    async fn bootstrap_rejects_rule_id_bound_to_different_issuer_and_conflicting_principal_refs() {
        use cc_lb_storage_api::{PrincipalCreate, PrincipalKind};
        let dir = tempfile::tempdir().unwrap();
        let storage = open_test_sqlite(&dir).await;

        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("iss-1".to_owned()),
                    name: "iss-1".to_owned(),
                    issuer_url: "https://iss-1.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();
        storage
            .create_federation_issuer(
                FederationIssuerCreate {
                    id: Some("iss-2".to_owned()),
                    name: "iss-2".to_owned(),
                    issuer_url: "https://iss-2.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some("{\"keys\":[]}".to_owned()),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();
        storage
            .create_federation_rule(
                FederationRuleCreate {
                    id: Some("shared-rule".to_owned()),
                    issuer_id: "iss-1".to_owned(),
                    name: "shared-rule".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        let bad_rule_issuer = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: Vec::new(),
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("shared-rule".to_owned()),
                issuer_id: "iss-2".to_owned(),
                name: "shared-rule".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::JitHuman,
                target_principal_id: None,
                target_principal_name: None,
                jit_template: Some(FederationJitTemplateConfig::default()),
                token_ttl_secs: 900,
                enabled: true,
            }],
        };
        let err = bootstrap_federation_config(&storage, &bad_rule_issuer, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(err.contains("conflicts with persisted rule"), "{err}");

        let p1 = PrincipalStore::create(
            &storage,
            PrincipalCreate {
                name: "principal-one".to_owned(),
                kind: PrincipalKind::Machine,
                allowed_models: vec![],
                allowed_upstreams: vec![],
                default_limits: vec![],
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            1_700_000_000,
        )
        .await
        .unwrap();
        let p2 = PrincipalStore::create(
            &storage,
            PrincipalCreate {
                name: "principal-two".to_owned(),
                kind: PrincipalKind::Machine,
                allowed_models: vec![],
                allowed_upstreams: vec![],
                default_limits: vec![],
                cache_keepalive: None,
                openai_oauth_compat: None,
            },
            1_700_000_000,
        )
        .await
        .unwrap();

        let bad_principal_ref = FederationConfig {
            enabled: true,
            token_issuer: "cc-lb".to_owned(),
            allow_loopback_jwks_http: false,
            issuers: Vec::new(),
            rules: vec![FederationRuleBootstrapConfig {
                id: Some("mismatch-principal-rule".to_owned()),
                issuer_id: "iss-2".to_owned(),
                name: "mismatch-principal-rule".to_owned(),
                match_claims: FederationMatchClaimsConfig::default(),
                mapping_mode: FederationMappingModeConfig::ExplicitPrincipal,
                target_principal_id: Some(p1.id.to_string()),
                target_principal_name: Some(p2.name),
                jit_template: None,
                token_ttl_secs: 900,
                enabled: true,
            }],
        };
        let err = bootstrap_federation_config(&storage, &bad_principal_ref, 1_700_000_010)
            .await
            .unwrap_err();
        assert!(
            err.contains("conflicts with target_principal_name"),
            "{err}"
        );
    }
}
