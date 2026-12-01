use std::collections::HashMap;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::{AeadError, AeadService};
use cc_lb_config::{
    FederationConfig, FederationJitTemplateConfig, FederationLimitConfig,
    FederationMappingModeConfig, FederationMatchClaimsConfig,
};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::{
    FederationIssuerCreate, FederationJitTemplate, FederationMappingMode, FederationMatchClaims,
    FederationRuleCreate, PrincipalStore, Storage, StorageError,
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

pub async fn bootstrap_federation_config(
    storage: &dyn Storage,
    cfg: &FederationConfig,
    now_unix_secs: u64,
) -> Result<(), String> {
    let mut issuer_aliases: HashMap<String, String> = HashMap::new();

    for issuer in &cfg.issuers {
        let existing_by_id = match issuer.id.as_deref() {
            Some(id) => storage
                .get_federation_issuer(id)
                .await
                .map_err(|e| format!("lookup federation issuer {id}: {e}"))?,
            None => None,
        };
        if let Some(existing) = existing_by_id {
            issuer_aliases.insert(existing.id.clone(), existing.id.clone());
            issuer_aliases.insert(issuer.name.clone(), existing.id);
            continue;
        }
        if let Some(existing) = storage
            .get_federation_issuer_by_url(&issuer.issuer_url)
            .await
            .map_err(|e| format!("lookup federation issuer by url {}: {e}", issuer.issuer_url))?
        {
            if let Some(id) = issuer.id.as_ref() {
                issuer_aliases.insert(id.clone(), existing.id.clone());
            }
            issuer_aliases.insert(issuer.name.clone(), existing.id);
            continue;
        }

        let create = FederationIssuerCreate {
            id: issuer.id.clone(),
            name: issuer.name.clone(),
            issuer_url: issuer.issuer_url.clone(),
            jwks_uri: issuer.jwks_uri.clone(),
            inline_jwks: issuer.inline_jwks.clone(),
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
                    issuer_aliases.insert(id.clone(), created.id.clone());
                }
                issuer_aliases.insert(issuer.name.clone(), created.id);
            }
            Err(StorageError::Conflict { .. }) => {
                if let Some(existing) = storage
                    .get_federation_issuer_by_url(&issuer.issuer_url)
                    .await
                    .map_err(|e| format!("reload conflicted federation issuer: {e}"))?
                {
                    if let Some(id) = issuer.id.as_ref() {
                        issuer_aliases.insert(id.clone(), existing.id.clone());
                    }
                    issuer_aliases.insert(issuer.name.clone(), existing.id);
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

    for rule in &cfg.rules {
        let resolved_issuer_id = if let Some(mapped) = issuer_aliases.get(&rule.issuer_id) {
            mapped.clone()
        } else if storage
            .get_federation_issuer(&rule.issuer_id)
            .await
            .map_err(|e| format!("lookup rule issuer '{}': {e}", rule.issuer_id))?
            .is_some()
        {
            rule.issuer_id.clone()
        } else {
            return Err(format!(
                "bootstrap federation rule '{}': issuer '{}' not found",
                rule.name, rule.issuer_id
            ));
        };

        if let Some(id) = rule.id.as_deref()
            && storage
                .get_federation_rule(id)
                .await
                .map_err(|e| format!("lookup federation rule {id}: {e}"))?
                .is_some()
        {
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
            (Some(raw_id), _) => {
                let parsed = Uuid::parse_str(raw_id).map_err(|err| {
                    format!(
                        "bootstrap federation rule '{}': invalid target_principal_id: {err}",
                        rule.name
                    )
                })?;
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
        exact_claims: cfg.exact_claims.clone(),
        allow_unverified_email: cfg.allow_unverified_email,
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
    Ok(FederationJitTemplate {
        name_prefix: cfg.name_prefix.clone(),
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
