use async_trait::async_trait;
use cc_lb_storage_api::{
    FederationConnectChange, FederationConnectChoice, FederationConnectRecord,
    FederationIssuerCreate, FederationIssuerRecord, FederationIssuerUpdate, FederationMappingMode,
    FederationMatchClaims, FederationRuleCreate, FederationRuleRecord, FederationRuleUpdate,
    FederationSigningKeyCreate, FederationSigningKeyRecord, FederationStore, JitIdentityOutcome,
    PrincipalCreate, PrincipalExternalIdentityRecord, PrincipalKind, PrincipalRecord,
    SigningKeyStatus, StorageError, StorageResult, normalize_and_validate_fallback_subject_claim,
    normalize_and_validate_proxy_header, validate_federation_id, validate_federation_issuer_fields,
    validate_federation_rule_fields, validate_identifier, validate_limits,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Row, postgres::PgRow};
use uuid::Uuid;

use crate::{
    adapter::{
        PostgresStorage, conflict, datetime_to_unix_secs, i64_to_u64, u64_to_i64,
        unix_secs_to_datetime,
    },
    error_map::map_sqlx_error,
};

use super::principals::{notify_principal_changed, principal_from_row};

async fn validate_rule_audiences(
    conn: &mut sqlx::PgConnection,
    issuer_id: &str,
    claims: &mut FederationMatchClaims,
) -> StorageResult<()> {
    // Conflicts with the issuer's FOR UPDATE lock, including when the rule's
    // write would not otherwise need to check its issuer foreign key.
    let audiences: sqlx::types::Json<Vec<String>> =
        sqlx::query_scalar("SELECT audiences FROM federation_issuers_v1 WHERE id = $1 FOR SHARE")
            .bind(issuer_id)
            .fetch_optional(conn)
            .await
            .map_err(map_sqlx_error)?
            .ok_or_else(|| StorageError::InvalidInput {
                field: "issuer_id".to_owned(),
                reason: "federation issuer does not exist".to_owned(),
            })?;
    if claims.audiences_any.is_empty() {
        return Ok(());
    }
    claims.normalize_audiences(&audiences.0)
}

#[async_trait]
impl FederationStore for PostgresStorage {
    async fn create_federation_issuer(
        &self,
        input: FederationIssuerCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationIssuerRecord> {
        validate_federation_issuer_fields(
            &input.name,
            &input.issuer_url,
            input.jwks_uri.as_deref(),
            input.inline_jwks.as_deref(),
            &input.audiences,
        )?;
        let proxy_header = normalize_and_validate_proxy_header(input.proxy_header.as_deref())?;
        let fallback_subject_claim =
            normalize_and_validate_fallback_subject_claim(input.fallback_subject_claim.as_deref())?;
        let id = resolve_record_id(input.id.as_deref(), "federation_issuer.id")?;
        let now = unix_secs_to_datetime(now_unix_secs, "federation_issuer.created_at")?;
        let audiences = serde_json::to_value(&input.audiences)?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "INSERT INTO federation_issuers_v1 (id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0, $11, $11) RETURNING id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(&id)
        .bind(input.name)
        .bind(input.issuer_url)
        .bind(input.jwks_uri)
        .bind(input.inline_jwks)
        .bind(proxy_header)
        .bind(fallback_subject_claim)
        .bind(audiences)
        .bind(input.enabled)
        .bind(input.seeded_by_config)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = issuer_from_row(row)?;
        notify_federation_changed(&mut tx, &record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn get_federation_issuer(
        &self,
        id: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>> {
        let row = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(issuer_from_row).transpose()
    }

    async fn get_federation_issuer_by_url(
        &self,
        issuer_url: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>> {
        let row = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE issuer_url = $1",
        )
        .bind(issuer_url)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(issuer_from_row).transpose()
    }

    async fn list_federation_issuers(&self) -> StorageResult<Vec<FederationIssuerRecord>> {
        let rows = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 ORDER BY name ASC, id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(issuer_from_row).collect()
    }

    async fn update_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
        update: FederationIssuerUpdate,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationIssuerRecord>> {
        let now = unix_secs_to_datetime(now_unix_secs, "federation_issuer.updated_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(existing_row) = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let current = issuer_from_row(existing_row)?;
        if current.revision != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "federation issuer revision conflict; current revision is {}",
                current.revision
            )));
        }

        let name = update.name.unwrap_or(current.name);
        let issuer_url = update.issuer_url.unwrap_or(current.issuer_url);
        let jwks_uri = update.jwks_uri.unwrap_or(current.jwks_uri);
        let inline_jwks = update.inline_jwks.unwrap_or(current.inline_jwks);
        let proxy_header = match update.proxy_header {
            Some(next) => normalize_and_validate_proxy_header(next.as_deref())?,
            None => current.proxy_header,
        };
        let fallback_subject_claim = match update.fallback_subject_claim {
            Some(next) => normalize_and_validate_fallback_subject_claim(next.as_deref())?,
            None => current.fallback_subject_claim,
        };
        let audiences_changed = update
            .audiences
            .as_ref()
            .is_some_and(|next| next != &current.audiences);
        let audiences = update.audiences.unwrap_or(current.audiences);
        let enabled = update.enabled.unwrap_or(current.enabled);
        let seeded_by_config = update.seeded_by_config.unwrap_or(current.seeded_by_config);
        validate_federation_issuer_fields(
            &name,
            &issuer_url,
            jwks_uri.as_deref(),
            inline_jwks.as_deref(),
            &audiences,
        )?;
        let audiences_val = serde_json::to_value(&audiences)?;
        if audiences_changed && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM federation_rules_v1 AS r, jsonb_array_elements_text(r.match_claims->'audiences_any') AS used(value) WHERE r.issuer_id = $1 AND NOT ($2::jsonb ? used.value))",
        )
        .bind(id)
        .bind(&audiences_val)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        {
            return Err(conflict("cannot remove an issuer audience used by a federation rule"));
        }

        let Some(row) = sqlx::query(
            "UPDATE federation_issuers_v1 SET name = $1, issuer_url = $2, jwks_uri = $3, inline_jwks = $4, proxy_header = $5, fallback_subject_claim = $6, audiences = $7, enabled = $8, seeded_by_config = $9, revision = revision + 1, updated_at = $10 WHERE id = $11 AND revision = $12 RETURNING id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(name)
        .bind(issuer_url)
        .bind(jwks_uri)
        .bind(inline_jwks)
        .bind(proxy_header)
        .bind(fallback_subject_claim)
        .bind(audiences_val)
        .bind(enabled)
        .bind(seeded_by_config)
        .bind(now)
        .bind(id)
        .bind(u64_to_i64(expected_revision, "federation_issuer.revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("federation issuer revision conflict"));
        };
        let record = issuer_from_row(row)?;
        notify_federation_changed(&mut tx, &record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn delete_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_connect(&mut tx).await?;
        let Some(current_rev) = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM federation_issuers_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        };
        let current_rev = i64_to_u64(current_rev, "federation_issuer.revision")?;
        if current_rev != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "federation issuer revision conflict; current revision is {current_rev}"
            )));
        }

        // The foreign keys drop the issuer from the choice; count that change.
        sqlx::query(
            "UPDATE federation_connect_v1 SET revision = revision + 1 WHERE default_issuer_id = $1 OR EXISTS (SELECT 1 FROM federation_connect_hidden_v1 WHERE issuer_id = $1)",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let result =
            sqlx::query("DELETE FROM federation_issuers_v1 WHERE id = $1 AND revision = $2")
                .bind(id)
                .bind(u64_to_i64(expected_revision, "federation_issuer.revision")?)
                .execute(&mut *tx)
                .await
                .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("federation issuer revision conflict"));
        }
        notify_federation_changed(&mut tx, id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn get_federation_connect(&self) -> StorageResult<FederationConnectRecord> {
        let mut conn = self.pool.acquire().await.map_err(map_sqlx_error)?;
        read_connect(&mut conn).await
    }

    async fn update_federation_connect(
        &self,
        expected_revision: u64,
        choice: FederationConnectChoice,
    ) -> StorageResult<FederationConnectChange> {
        choice.validate()?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        lock_connect(&mut tx).await?;
        let current = read_connect(&mut tx).await?;
        if current.revision != expected_revision {
            return Err(conflict(format!(
                "federation connect revision conflict; current revision is {}",
                current.revision
            )));
        }
        let unknown: Option<String> = sqlx::query_scalar(
            "SELECT wanted FROM unnest($1::text[]) AS wanted WHERE NOT EXISTS (SELECT 1 FROM federation_issuers_v1 WHERE id = wanted) LIMIT 1",
        )
        .bind(choice.issuer_ids())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if let Some(id) = unknown {
            return Err(choice.unknown_issuer(&id));
        }
        sqlx::query(
            "UPDATE federation_connect_v1 SET default_issuer_id = $1, revision = revision + 1 WHERE id = 1",
        )
        .bind(&choice.default_issuer_id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query("DELETE FROM federation_connect_hidden_v1")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query(
            "INSERT INTO federation_connect_hidden_v1 (issuer_id) SELECT unnest($1::text[])",
        )
        .bind(choice.hidden_issuer_ids.iter().collect::<Vec<_>>())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(FederationConnectChange {
            before: current.choice,
            after: FederationConnectRecord {
                choice,
                revision: expected_revision + 1,
            },
        })
    }

    // Rule writes lock the issuer before updating a rule row so they serialize
    // with issuer audience changes and deletes.
    async fn create_federation_rule(
        &self,
        mut input: FederationRuleCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationRuleRecord> {
        validate_federation_rule_fields(
            &input.name,
            &input.match_claims,
            input.mapping_mode,
            input.target_principal_id,
            input.jit_template.as_ref(),
            input.token_ttl_secs,
        )?;
        let id = resolve_record_id(input.id.as_deref(), "federation_rule.id")?;
        let now = unix_secs_to_datetime(now_unix_secs, "federation_rule.created_at")?;
        let jit_template = input
            .jit_template
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?;
        let ttl = u64_to_i64(input.token_ttl_secs, "federation_rule.token_ttl_secs")?;

        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        validate_rule_audiences(&mut tx, &input.issuer_id, &mut input.match_claims).await?;
        let match_claims = serde_json::to_value(&input.match_claims)?;
        if let Some(principal_id) = input.target_principal_id {
            ensure_live_principal_in_tx(&mut tx, principal_id).await?;
        }
        let row = sqlx::query(
            "INSERT INTO federation_rules_v1 (id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0, $11, $11) RETURNING id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(&id)
        .bind(input.issuer_id)
        .bind(input.name)
        .bind(match_claims)
        .bind(mapping_mode_to_str(input.mapping_mode))
        .bind(input.target_principal_id)
        .bind(jit_template)
        .bind(ttl)
        .bind(input.enabled)
        .bind(input.seeded_by_config)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = rule_from_row(row)?;
        notify_federation_changed(&mut tx, &record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn get_federation_rule(&self, id: &str) -> StorageResult<Option<FederationRuleRecord>> {
        let row = sqlx::query(
            "SELECT id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(rule_from_row).transpose()
    }

    async fn list_federation_rules(
        &self,
        issuer_id: Option<&str>,
    ) -> StorageResult<Vec<FederationRuleRecord>> {
        let rows = match issuer_id {
            Some(issuer_id) => {
                sqlx::query(
                    "SELECT id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE issuer_id = $1 ORDER BY name ASC, id ASC",
                )
                .bind(issuer_id)
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?
            }
            None => {
                sqlx::query(
                    "SELECT id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 ORDER BY issuer_id ASC, name ASC, id ASC",
                )
                .fetch_all(&self.pool)
                .await
                .map_err(map_sqlx_error)?
            }
        };
        rows.into_iter().map(rule_from_row).collect()
    }

    async fn update_federation_rule(
        &self,
        id: &str,
        expected_revision: u64,
        update: FederationRuleUpdate,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationRuleRecord>> {
        let now = unix_secs_to_datetime(now_unix_secs, "federation_rule.updated_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(existing_row) = sqlx::query(
            "SELECT id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let current = rule_from_row(existing_row)?;
        if current.revision != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "federation rule revision conflict; current revision is {}",
                current.revision
            )));
        }

        let cc_lb_storage_api::federation::ResolvedFederationRuleFields {
            name,
            mut match_claims,
            mapping_mode,
            target_principal_id,
            jit_template,
            token_ttl_secs,
            enabled,
            seeded_by_config,
        } = update.resolve_fields(&current);

        validate_federation_rule_fields(
            &name,
            &match_claims,
            mapping_mode,
            target_principal_id,
            jit_template.as_ref(),
            token_ttl_secs,
        )?;
        validate_rule_audiences(&mut tx, &current.issuer_id, &mut match_claims).await?;
        let target_changed_or_active = enabled
            || current.target_principal_id != target_principal_id
            || current.mapping_mode != FederationMappingMode::ExplicitPrincipal;
        if mapping_mode == FederationMappingMode::ExplicitPrincipal
            && target_changed_or_active
            && let Some(principal_id) = target_principal_id
        {
            ensure_live_principal_in_tx(&mut tx, principal_id).await?;
        }
        let match_claims_val = serde_json::to_value(&match_claims)?;
        let jit_template_val = jit_template
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?;
        let ttl = u64_to_i64(token_ttl_secs, "federation_rule.token_ttl_secs")?;

        let Some(row) = sqlx::query(
            "UPDATE federation_rules_v1 SET name = $1, match_claims = $2, mapping_mode = $3, target_principal_id = $4, jit_template = $5, token_ttl_secs = $6, enabled = $7, seeded_by_config = $8, revision = revision + 1, updated_at = $9 WHERE id = $10 AND revision = $11 RETURNING id, issuer_id, name, match_claims, mapping_mode, target_principal_id, jit_template, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(name)
        .bind(match_claims_val)
        .bind(mapping_mode_to_str(mapping_mode))
        .bind(target_principal_id)
        .bind(jit_template_val)
        .bind(ttl)
        .bind(enabled)
        .bind(seeded_by_config)
        .bind(now)
        .bind(id)
        .bind(u64_to_i64(expected_revision, "federation_rule.revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("federation rule revision conflict"));
        };
        let record = rule_from_row(row)?;
        notify_federation_changed(&mut tx, &record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn delete_federation_rule(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(current_rev) = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM federation_rules_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(false);
        };
        let current_rev = i64_to_u64(current_rev, "federation_rule.revision")?;
        if current_rev != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "federation rule revision conflict; current revision is {current_rev}"
            )));
        }

        let result = sqlx::query("DELETE FROM federation_rules_v1 WHERE id = $1 AND revision = $2")
            .bind(id)
            .bind(u64_to_i64(expected_revision, "federation_rule.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        if result.rows_affected() == 0 {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("federation rule revision conflict"));
        }
        notify_federation_changed(&mut tx, id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn get_external_identity(
        &self,
        authority: &str,
        subject: &str,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>> {
        let row = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE authority = $1 AND subject = $2",
        )
        .bind(authority)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        row.map(external_identity_from_row).transpose()
    }

    async fn bind_external_identity(
        &self,
        authority: &str,
        subject: &str,
        principal_id: Uuid,
        issuer_id: Option<&str>,
        rule_id: Option<&str>,
        email_snapshot: Option<&str>,
        now_unix_secs: u64,
    ) -> StorageResult<PrincipalExternalIdentityRecord> {
        validate_non_empty_no_nul("external_identity.authority", authority)?;
        validate_non_empty_no_nul("external_identity.subject", subject)?;
        let now = unix_secs_to_datetime(now_unix_secs, "external_identity.created_at")?;
        let id = Uuid::new_v4();
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        ensure_live_principal_in_tx(&mut tx, principal_id).await?;
        let row = sqlx::query(
            "INSERT INTO principal_external_identities_v1 (id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8) RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(id)
        .bind(authority)
        .bind(subject)
        .bind(principal_id)
        .bind(issuer_id)
        .bind(rule_id)
        .bind(email_snapshot)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = external_identity_from_row(row)?;
        notify_federation_changed(&mut tx, &record.id.to_string()).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn list_external_identities_for_principal(
        &self,
        principal_id: Uuid,
    ) -> StorageResult<Vec<PrincipalExternalIdentityRecord>> {
        let rows = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE principal_id = $1 ORDER BY authority ASC, subject ASC",
        )
        .bind(principal_id)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(external_identity_from_row).collect()
    }

    async fn list_external_identities(
        &self,
        limit: usize,
        offset: usize,
    ) -> StorageResult<Vec<PrincipalExternalIdentityRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 ORDER BY last_seen_at DESC, id ASC LIMIT $1 OFFSET $2",
        )
        .bind(u64_to_i64(limit as u64, "external_identity.limit")?)
        .bind(u64_to_i64(offset as u64, "external_identity.offset")?)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(external_identity_from_row).collect()
    }

    async fn delete_external_identity(
        &self,
        id: Uuid,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "DELETE FROM principal_external_identities_v1 WHERE id = $1 RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let deleted = row.map(external_identity_from_row).transpose()?;
        if deleted.is_some() {
            crate::adapter::meta::lock_meta_value(&mut tx, "federation_unlink_seq").await?;
            sqlx::query(
                "INSERT INTO meta (key, value) VALUES ('federation_unlink_seq', '1') \
                 ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(meta.value AS BIGINT) + 1 AS TEXT)",
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            notify_federation_changed(&mut tx, &id.to_string()).await?;
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(deleted)
    }

    async fn ensure_or_get_jit_principal_identity(
        &self,
        authority: &str,
        subject: &str,
        issuer_id: &str,
        rule_id: &str,
        email_snapshot: Option<&str>,
        principal_create: PrincipalCreate,
        now_unix_secs: u64,
    ) -> StorageResult<JitIdentityOutcome> {
        validate_non_empty_no_nul("external_identity.authority", authority)?;
        validate_non_empty_no_nul("external_identity.subject", subject)?;
        validate_identifier("principal.name", &principal_create.name)?;
        validate_limits("default_limits", &principal_create.default_limits)?;
        let now = unix_secs_to_datetime(now_unix_secs, "jit_identity.now")?;

        if let Some(outcome) =
            try_refresh_existing_jit_identity(self, authority, subject, email_snapshot, now).await?
        {
            return Ok(outcome);
        }

        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        if let Some(existing_row) = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE authority = $1 AND subject = $2 FOR UPDATE",
        )
        .bind(authority)
        .bind(subject)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        {
            let mut identity = external_identity_from_row(existing_row)?;
            let principal = load_live_principal_in_tx(&mut tx, identity.principal_id).await?;
            let updated_row = sqlx::query(
                "UPDATE principal_external_identities_v1 SET last_seen_at = $1, email_snapshot = COALESCE($2, email_snapshot) WHERE id = $3 RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
            )
            .bind(now)
            .bind(email_snapshot)
            .bind(identity.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
            identity = external_identity_from_row(updated_row)?;
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(JitIdentityOutcome {
                principal,
                identity,
                created_new: false,
            });
        }

        let principal = insert_jit_principal_in_tx(&mut tx, &principal_create, now).await?;
        let identity_id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO principal_external_identities_v1 (id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8) ON CONFLICT (authority, subject) DO NOTHING RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(identity_id)
        .bind(authority)
        .bind(subject)
        .bind(principal.id)
        .bind(issuer_id)
        .bind(rule_id)
        .bind(email_snapshot)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let Some(identity_row) = inserted else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return try_refresh_existing_jit_identity(
                self,
                authority,
                subject,
                email_snapshot,
                now,
            )
            .await?
            .ok_or_else(|| StorageError::Conflict {
                message: "concurrent external identity disappeared during jit resolution"
                    .to_owned(),
            });
        };

        let identity = external_identity_from_row(identity_row)?;
        notify_principal_changed(&mut tx, principal.id).await?;
        notify_federation_changed(&mut tx, &identity.id.to_string()).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(JitIdentityOutcome {
            principal,
            identity,
            created_new: true,
        })
    }

    async fn list_federation_signing_keys(&self) -> StorageResult<Vec<FederationSigningKeyRecord>> {
        let rows = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 ORDER BY created_at DESC, kid ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(signing_key_from_row).collect()
    }

    async fn get_or_init_active_signing_key(
        &self,
        candidate: FederationSigningKeyCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationSigningKeyRecord> {
        validate_signing_key_create(&candidate)?;
        if let Some(row) = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 WHERE status = 'active' LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?
        {
            return signing_key_from_row(row);
        }

        let now = unix_secs_to_datetime(now_unix_secs, "federation_signing_key.created_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let inserted = sqlx::query(
            "INSERT INTO federation_signing_keys_v1 (kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at) VALUES ($1, $2, $3, $4, 'active', $5) ON CONFLICT (status) WHERE status = 'active' DO NOTHING RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(&candidate.kid)
        .bind(&candidate.algorithm)
        .bind(&candidate.public_key_b64)
        .bind(&candidate.private_key_ciphertext)
        .bind(now)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        if let Some(row) = inserted {
            let record = signing_key_from_row(row)?;
            notify_signing_key_changed(&mut tx, &record.kid).await?;
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(record);
        }

        tx.commit().await.map_err(map_sqlx_error)?;
        let winner_row = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 WHERE status = 'active' LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?
        .ok_or_else(|| StorageError::Conflict {
            message: "active federation signing key missing after conflict".to_owned(),
        })?;
        signing_key_from_row(winner_row)
    }

    async fn rotate_federation_signing_key(
        &self,
        next_key: FederationSigningKeyCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationSigningKeyRecord> {
        validate_signing_key_create(&next_key)?;
        let now = unix_secs_to_datetime(now_unix_secs, "federation_signing_key.rotated_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        sqlx::query(
            "UPDATE federation_signing_keys_v1 SET status = 'verify_only', rotated_at = $1 WHERE status = 'active'",
        )
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let row = sqlx::query(
            "INSERT INTO federation_signing_keys_v1 (kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at) VALUES ($1, $2, $3, $4, 'active', $5) RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(&next_key.kid)
        .bind(&next_key.algorithm)
        .bind(&next_key.public_key_b64)
        .bind(&next_key.private_key_ciphertext)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = signing_key_from_row(row)?;
        notify_signing_key_changed(&mut tx, &record.kid).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn retire_federation_signing_key(
        &self,
        kid: &str,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationSigningKeyRecord>> {
        let now = unix_secs_to_datetime(now_unix_secs, "federation_signing_key.retired_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(existing_row) = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 WHERE kid = $1 FOR UPDATE",
        )
        .bind(kid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let existing = signing_key_from_row(existing_row)?;
        match existing.status {
            SigningKeyStatus::Active => {
                tx.rollback().await.map_err(map_sqlx_error)?;
                return Err(conflict(
                    "cannot retire active federation signing key; rotate first",
                ));
            }
            SigningKeyStatus::Retired => {
                tx.rollback().await.map_err(map_sqlx_error)?;
                return Ok(Some(existing));
            }
            SigningKeyStatus::VerifyOnly => {}
        }

        let row = sqlx::query(
            "UPDATE federation_signing_keys_v1 SET status = 'retired', retired_at = $1 WHERE kid = $2 RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(now)
        .bind(kid)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = signing_key_from_row(row)?;
        notify_signing_key_changed(&mut tx, &record.kid).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn federation_revision_fingerprint(&self) -> StorageResult<String> {
        let issuers = sqlx::query_as::<_, (String, i64, DateTime<Utc>, bool)>(
            "SELECT id, revision, updated_at, enabled FROM federation_issuers_v1 ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let rules = sqlx::query_as::<_, (String, String, i64, DateTime<Utc>, bool)>(
            "SELECT id, issuer_id, revision, updated_at, enabled FROM federation_rules_v1 ORDER BY id ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        let keys = sqlx::query_as::<
            _,
            (String, String, Option<DateTime<Utc>>, Option<DateTime<Utc>>),
        >(
            "SELECT kid, status, rotated_at, retired_at FROM federation_signing_keys_v1 ORDER BY kid ASC",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        let mut hasher = Sha256::new();
        for (id, rev, updated_at, enabled) in issuers {
            let ts = datetime_to_unix_secs(updated_at, "federation_issuer.updated_at")? as i64;
            hasher.update(b"I:");
            hasher.update(id.as_bytes());
            hasher.update(b":");
            hasher.update(rev.to_le_bytes());
            hasher.update(ts.to_le_bytes());
            hasher.update([u8::from(enabled)]);
        }
        for (id, issuer_id, rev, updated_at, enabled) in rules {
            let ts = datetime_to_unix_secs(updated_at, "federation_rule.updated_at")? as i64;
            hasher.update(b"R:");
            hasher.update(id.as_bytes());
            hasher.update(b":");
            hasher.update(issuer_id.as_bytes());
            hasher.update(rev.to_le_bytes());
            hasher.update(ts.to_le_bytes());
            hasher.update([u8::from(enabled)]);
        }
        for (kid, status, rotated_at, retired_at) in keys {
            let rot = rotated_at
                .map(|v| datetime_to_unix_secs(v, "federation_signing_key.rotated_at"))
                .transpose()?
                .map(|v| v as i64)
                .unwrap_or(-1);
            let ret = retired_at
                .map(|v| datetime_to_unix_secs(v, "federation_signing_key.retired_at"))
                .transpose()?
                .map(|v| v as i64)
                .unwrap_or(-1);
            hasher.update(b"K:");
            hasher.update(kid.as_bytes());
            hasher.update(b":");
            hasher.update(status.as_bytes());
            hasher.update(rot.to_le_bytes());
            hasher.update(ret.to_le_bytes());
        }
        let unlink_seq = sqlx::query_scalar::<_, String>(
            "SELECT value FROM meta WHERE key = 'federation_unlink_seq'",
        )
        .fetch_optional(&self.pool)
        .await
        .map_err(map_sqlx_error)?
        .unwrap_or_default();
        hasher.update(b"U:");
        hasher.update(unlink_seq.as_bytes());
        let digest = hasher.finalize();
        let mut out = String::with_capacity(digest.len() * 2);
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{byte:02x}");
        }
        Ok(out)
    }
}

async fn try_refresh_existing_jit_identity(
    storage: &PostgresStorage,
    authority: &str,
    subject: &str,
    email_snapshot: Option<&str>,
    now: DateTime<Utc>,
) -> StorageResult<Option<JitIdentityOutcome>> {
    let mut tx = storage.pool.begin().await.map_err(map_sqlx_error)?;
    let Some(existing_row) = sqlx::query(
        "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE authority = $1 AND subject = $2 FOR UPDATE",
    )
    .bind(authority)
    .bind(subject)
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_sqlx_error)?
    else {
        tx.rollback().await.map_err(map_sqlx_error)?;
        return Ok(None);
    };
    let mut identity = external_identity_from_row(existing_row)?;
    let principal = load_live_principal_in_tx(&mut tx, identity.principal_id).await?;
    let updated_row = sqlx::query(
        "UPDATE principal_external_identities_v1 SET last_seen_at = $1, email_snapshot = COALESCE($2, email_snapshot) WHERE id = $3 RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
    )
    .bind(now)
    .bind(email_snapshot)
    .bind(identity.id)
    .fetch_one(&mut *tx)
    .await
    .map_err(map_sqlx_error)?;
    identity = external_identity_from_row(updated_row)?;
    tx.commit().await.map_err(map_sqlx_error)?;
    Ok(Some(JitIdentityOutcome {
        principal,
        identity,
        created_new: false,
    }))
}

async fn ensure_live_principal_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    principal_id: Uuid,
) -> StorageResult<()> {
    let exists = sqlx::query_scalar::<_, i32>(
        "SELECT 1 FROM principals_v1 WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(principal_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?;
    if exists.is_none() {
        return Err(StorageError::PrincipalNotFound {
            id: principal_id.to_string(),
        });
    }
    Ok(())
}

async fn load_live_principal_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    principal_id: Uuid,
) -> StorageResult<PrincipalRecord> {
    let Some(row) = sqlx::query(
        "SELECT id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat FROM principals_v1 WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(principal_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(map_sqlx_error)?
    else {
        return Err(StorageError::PrincipalNotFound {
            id: principal_id.to_string(),
        });
    };
    principal_from_row(row)
}

async fn insert_jit_principal_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    input: &PrincipalCreate,
    now: DateTime<Utc>,
) -> StorageResult<PrincipalRecord> {
    let id = Uuid::new_v4();
    let allowed_models = serde_json::to_value(&input.allowed_models)?;
    let default_limits = serde_json::to_value(&input.default_limits)?;
    let cache_keepalive = input
        .cache_keepalive
        .as_ref()
        .map(serde_json::to_value)
        .transpose()?;
    let openai_oauth_compat = input
        .openai_oauth_compat
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(serde_json::to_value)
        .transpose()?;

    sqlx::query("SAVEPOINT jit_principal_insert")
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;

    let row = match try_insert_principal_row(
        tx,
        id,
        &input.name,
        input.kind,
        &allowed_models,
        &input.allowed_upstreams,
        &default_limits,
        cache_keepalive.as_ref(),
        openai_oauth_compat.as_ref(),
        now,
    )
    .await
    {
        Ok(row) => {
            sqlx::query("RELEASE SAVEPOINT jit_principal_insert")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;
            row
        }
        Err(StorageError::Conflict { .. }) => {
            sqlx::query("ROLLBACK TO SAVEPOINT jit_principal_insert")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;
            sqlx::query("RELEASE SAVEPOINT jit_principal_insert")
                .execute(&mut **tx)
                .await
                .map_err(map_sqlx_error)?;

            let disambiguated = disambiguate_principal_name(&input.name, id);
            validate_identifier("principal.name", &disambiguated)?;
            try_insert_principal_row(
                tx,
                id,
                &disambiguated,
                input.kind,
                &allowed_models,
                &input.allowed_upstreams,
                &default_limits,
                cache_keepalive.as_ref(),
                openai_oauth_compat.as_ref(),
                now,
            )
            .await?
        }
        Err(err) => return Err(err),
    };

    super::plugin_registry::seed_default_principal_chains_in_tx(tx, id).await?;

    principal_from_row(row)
}

#[allow(clippy::too_many_arguments)]
async fn try_insert_principal_row(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    name: &str,
    kind: PrincipalKind,
    allowed_models: &Value,
    allowed_upstreams: &[Uuid],
    default_limits: &Value,
    cache_keepalive: Option<&Value>,
    openai_oauth_compat: Option<&Value>,
    now: DateTime<Utc>,
) -> StorageResult<PgRow> {
    sqlx::query(
        "INSERT INTO principals_v1 (id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, revision, created_at, updated_at, cache_keepalive, openai_oauth_compat) VALUES ($1, $2, $3, $4, $5, $6, TRUE, 0, $7, $7, $8, $9) RETURNING id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat",
    )
    .bind(id)
    .bind(name)
    .bind(match kind {
        PrincipalKind::Machine => "machine",
        PrincipalKind::Human => "human",
        PrincipalKind::Admin => "admin",
    })
    .bind(allowed_models)
    .bind(allowed_upstreams)
    .bind(default_limits)
    .bind(now)
    .bind(cache_keepalive)
    .bind(openai_oauth_compat)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_sqlx_error)
}

async fn notify_federation_changed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
) -> StorageResult<()> {
    sqlx::query("SELECT pg_notify('cclb_federation_changed', $1)")
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

async fn notify_signing_key_changed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    kid: &str,
) -> StorageResult<()> {
    sqlx::query("SELECT pg_notify('cclb_federation_signing_key_changed', $1)")
        .bind(kid)
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

fn disambiguate_principal_name(base: &str, id: Uuid) -> String {
    let suffix = &id.simple().to_string()[..8];
    let prefix: String = base.chars().take(119).collect();
    format!("{prefix}-{suffix}")
}

fn resolve_record_id(provided: Option<&str>, field: &str) -> StorageResult<String> {
    match provided {
        Some(raw) => {
            validate_federation_id(field, raw)?;
            Ok(raw.to_owned())
        }
        None => Ok(Uuid::new_v4().to_string()),
    }
}

fn validate_non_empty_no_nul(field: &str, value: &str) -> StorageResult<()> {
    if value.trim().is_empty() || value.contains('\0') {
        return Err(StorageError::InvalidInput {
            field: field.to_owned(),
            reason: "cannot be empty or contain NUL bytes".to_owned(),
        });
    }
    Ok(())
}

fn validate_signing_key_create(input: &FederationSigningKeyCreate) -> StorageResult<()> {
    validate_identifier("federation_signing_key.kid", &input.kid)?;
    if input.algorithm != "EdDSA" {
        return Err(StorageError::InvalidInput {
            field: "federation_signing_key.algorithm".to_owned(),
            reason: "only EdDSA is supported".to_owned(),
        });
    }
    validate_non_empty_no_nul(
        "federation_signing_key.public_key_b64",
        &input.public_key_b64,
    )?;
    validate_non_empty_no_nul(
        "federation_signing_key.private_key_ciphertext",
        &input.private_key_ciphertext,
    )?;
    Ok(())
}

/// Serializes writes of the Connect choice with issuer deletes. Always the
/// first lock taken, so the two cannot deadlock over an issuer row.
async fn lock_connect(conn: &mut sqlx::PgConnection) -> StorageResult<()> {
    sqlx::query("SELECT id FROM federation_connect_v1 WHERE id = 1 FOR UPDATE")
        .execute(conn)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

async fn read_connect(conn: &mut sqlx::PgConnection) -> StorageResult<FederationConnectRecord> {
    let (default_issuer_id, hidden, revision): (Option<String>, Vec<String>, i64) =
        sqlx::query_as(
            "SELECT default_issuer_id, ARRAY(SELECT issuer_id FROM federation_connect_hidden_v1), revision FROM federation_connect_v1 WHERE id = 1",
        )
        .fetch_one(conn)
        .await
        .map_err(map_sqlx_error)?;
    Ok(FederationConnectRecord {
        choice: FederationConnectChoice {
            default_issuer_id,
            hidden_issuer_ids: hidden.into_iter().collect(),
        },
        revision: i64_to_u64(revision, "federation_connect.revision")?,
    })
}

fn issuer_from_row(row: PgRow) -> StorageResult<FederationIssuerRecord> {
    let audiences_val: Value = row.try_get("audiences").map_err(map_sqlx_error)?;
    let revision: i64 = row.try_get("revision").map_err(map_sqlx_error)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(map_sqlx_error)?;
    let updated_at: DateTime<Utc> = row.try_get("updated_at").map_err(map_sqlx_error)?;
    Ok(FederationIssuerRecord {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        name: row.try_get("name").map_err(map_sqlx_error)?,
        issuer_url: row.try_get("issuer_url").map_err(map_sqlx_error)?,
        jwks_uri: row.try_get("jwks_uri").map_err(map_sqlx_error)?,
        inline_jwks: row.try_get("inline_jwks").map_err(map_sqlx_error)?,
        proxy_header: row.try_get("proxy_header").map_err(map_sqlx_error)?,
        fallback_subject_claim: row
            .try_get("fallback_subject_claim")
            .map_err(map_sqlx_error)?,
        audiences: serde_json::from_value(audiences_val)?,
        enabled: row.try_get("enabled").map_err(map_sqlx_error)?,
        seeded_by_config: row.try_get("seeded_by_config").map_err(map_sqlx_error)?,
        revision: i64_to_u64(revision, "federation_issuer.revision")?,
        created_at_unix_secs: datetime_to_unix_secs(created_at, "federation_issuer.created_at")?,
        updated_at_unix_secs: datetime_to_unix_secs(updated_at, "federation_issuer.updated_at")?,
    })
}

fn rule_from_row(row: PgRow) -> StorageResult<FederationRuleRecord> {
    let match_claims_val: Value = row.try_get("match_claims").map_err(map_sqlx_error)?;
    let mapping_mode_raw: String = row.try_get("mapping_mode").map_err(map_sqlx_error)?;
    let target_principal_id: Option<Uuid> =
        row.try_get("target_principal_id").map_err(map_sqlx_error)?;
    let jit_template_val: Option<Value> = row.try_get("jit_template").map_err(map_sqlx_error)?;
    let token_ttl_secs: i64 = row.try_get("token_ttl_secs").map_err(map_sqlx_error)?;
    let revision: i64 = row.try_get("revision").map_err(map_sqlx_error)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(map_sqlx_error)?;
    let updated_at: DateTime<Utc> = row.try_get("updated_at").map_err(map_sqlx_error)?;

    let match_claims: FederationMatchClaims = serde_json::from_value(match_claims_val)?;
    let jit_template = jit_template_val.map(serde_json::from_value).transpose()?;

    Ok(FederationRuleRecord {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        issuer_id: row.try_get("issuer_id").map_err(map_sqlx_error)?,
        name: row.try_get("name").map_err(map_sqlx_error)?,
        match_claims,
        mapping_mode: mapping_mode_from_str(&mapping_mode_raw)?,
        target_principal_id,
        jit_template,
        token_ttl_secs: i64_to_u64(token_ttl_secs, "federation_rule.token_ttl_secs")?,
        enabled: row.try_get("enabled").map_err(map_sqlx_error)?,
        seeded_by_config: row.try_get("seeded_by_config").map_err(map_sqlx_error)?,
        revision: i64_to_u64(revision, "federation_rule.revision")?,
        created_at_unix_secs: datetime_to_unix_secs(created_at, "federation_rule.created_at")?,
        updated_at_unix_secs: datetime_to_unix_secs(updated_at, "federation_rule.updated_at")?,
    })
}

fn external_identity_from_row(row: PgRow) -> StorageResult<PrincipalExternalIdentityRecord> {
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(map_sqlx_error)?;
    let last_seen_at: DateTime<Utc> = row.try_get("last_seen_at").map_err(map_sqlx_error)?;
    Ok(PrincipalExternalIdentityRecord {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        authority: row.try_get("authority").map_err(map_sqlx_error)?,
        subject: row.try_get("subject").map_err(map_sqlx_error)?,
        principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
        issuer_id: row.try_get("issuer_id").map_err(map_sqlx_error)?,
        rule_id: row.try_get("rule_id").map_err(map_sqlx_error)?,
        email_snapshot: row.try_get("email_snapshot").map_err(map_sqlx_error)?,
        created_at_unix_secs: datetime_to_unix_secs(created_at, "external_identity.created_at")?,
        last_seen_unix_secs: datetime_to_unix_secs(last_seen_at, "external_identity.last_seen_at")?,
    })
}

fn signing_key_from_row(row: PgRow) -> StorageResult<FederationSigningKeyRecord> {
    let status_raw: String = row.try_get("status").map_err(map_sqlx_error)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(map_sqlx_error)?;
    let rotated_at: Option<DateTime<Utc>> = row.try_get("rotated_at").map_err(map_sqlx_error)?;
    let retired_at: Option<DateTime<Utc>> = row.try_get("retired_at").map_err(map_sqlx_error)?;
    Ok(FederationSigningKeyRecord {
        kid: row.try_get("kid").map_err(map_sqlx_error)?,
        algorithm: row.try_get("algorithm").map_err(map_sqlx_error)?,
        public_key_b64: row.try_get("public_key_b64").map_err(map_sqlx_error)?,
        private_key_ciphertext: row
            .try_get("private_key_ciphertext")
            .map_err(map_sqlx_error)?,
        status: SigningKeyStatus::from_db_str(&status_raw)?,
        created_at_unix_secs: datetime_to_unix_secs(
            created_at,
            "federation_signing_key.created_at",
        )?,
        rotated_at_unix_secs: rotated_at
            .map(|v| datetime_to_unix_secs(v, "federation_signing_key.rotated_at"))
            .transpose()?,
        retired_at_unix_secs: retired_at
            .map(|v| datetime_to_unix_secs(v, "federation_signing_key.retired_at"))
            .transpose()?,
    })
}

fn mapping_mode_to_str(mode: FederationMappingMode) -> &'static str {
    match mode {
        FederationMappingMode::ExplicitPrincipal => "explicit_principal",
        FederationMappingMode::JitHuman => "jit_human",
    }
}

fn mapping_mode_from_str(raw: &str) -> StorageResult<FederationMappingMode> {
    match raw {
        "explicit_principal" => Ok(FederationMappingMode::ExplicitPrincipal),
        "jit_human" => Ok(FederationMappingMode::JitHuman),
        other => Err(StorageError::Corrupted {
            message: format!("invalid federation mapping_mode {other}"),
        }),
    }
}
