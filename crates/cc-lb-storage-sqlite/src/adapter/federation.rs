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
use sha2::{Digest, Sha256};
use sqlx::{Row, Sqlite, Transaction, sqlite::SqliteRow};
use uuid::Uuid;

use crate::{SqliteStorage, map_sqlx_error};

use super::principals::principal_from_row;

async fn validate_rule_audiences(
    conn: &mut sqlx::SqliteConnection,
    issuer_id: &str,
    claims: &mut FederationMatchClaims,
) -> StorageResult<()> {
    let audiences: String =
        sqlx::query_scalar("SELECT audiences_json FROM federation_issuers_v1 WHERE id = ?")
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
    let audiences: Vec<String> = serde_json::from_str(&audiences)?;
    claims.normalize_audiences(&audiences)
}

#[async_trait]
impl FederationStore for SqliteStorage {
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
        let now = u64_to_i64(now_unix_secs, "federation_issuer.created_at")?;
        let audiences_json = serde_json::to_string(&input.audiences)?;
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "INSERT INTO federation_issuers_v1 (id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?) RETURNING id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(id)
        .bind(input.name)
        .bind(input.issuer_url)
        .bind(input.jwks_uri)
        .bind(input.inline_jwks)
        .bind(proxy_header)
        .bind(fallback_subject_claim)
        .bind(audiences_json)
        .bind(input.enabled)
        .bind(input.seeded_by_config)
        .bind(now)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let record = issuer_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn get_federation_issuer(
        &self,
        id: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>> {
        let row = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        row.map(issuer_from_row).transpose()
    }

    async fn get_federation_issuer_by_url(
        &self,
        issuer_url: &str,
    ) -> StorageResult<Option<FederationIssuerRecord>> {
        let row = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE issuer_url = ?",
        )
        .bind(issuer_url)
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        row.map(issuer_from_row).transpose()
    }

    async fn list_federation_issuers(&self) -> StorageResult<Vec<FederationIssuerRecord>> {
        let rows = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 ORDER BY name ASC, id ASC",
        )
        .fetch_all(self.pool())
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
        let now = u64_to_i64(now_unix_secs, "federation_issuer.updated_at")?;
        let mut tx = self.begin_immediate().await?;
        let Some(existing_row) = sqlx::query(
            "SELECT id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_issuers_v1 WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            return Ok(None);
        };
        let current = issuer_from_row(existing_row)?;
        if current.revision != expected_revision {
            return Err(revision_conflict("federation issuer", current.revision));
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
        let audiences_json = serde_json::to_string(&audiences)?;
        if audiences_changed && sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM federation_rules_v1 AS r, json_each(r.match_claims_json, '$.audiences_any') AS used WHERE r.issuer_id = ? AND used.value NOT IN (SELECT value FROM json_each(?)))",
        )
        .bind(id)
        .bind(&audiences_json)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        {
            return Err(StorageError::Conflict {
                message: "cannot remove an issuer audience used by a federation rule".to_owned(),
            });
        }

        let row = sqlx::query(
            "UPDATE federation_issuers_v1 SET name = ?, issuer_url = ?, jwks_uri = ?, inline_jwks = ?, proxy_header = ?, fallback_subject_claim = ?, audiences_json = ?, enabled = ?, seeded_by_config = ?, revision = revision + 1, updated_at = ? WHERE id = ? AND revision = ? RETURNING id, name, issuer_url, jwks_uri, inline_jwks, proxy_header, fallback_subject_claim, audiences_json, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(name)
        .bind(issuer_url)
        .bind(jwks_uri)
        .bind(inline_jwks)
        .bind(proxy_header)
        .bind(fallback_subject_claim)
        .bind(audiences_json)
        .bind(enabled)
        .bind(seeded_by_config)
        .bind(now)
        .bind(id)
        .bind(u64_to_i64(expected_revision, "federation_issuer.revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let Some(row) = row else {
            return Err(StorageError::Conflict {
                message: "federation issuer revision conflict".to_owned(),
            });
        };
        let record = issuer_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn delete_federation_issuer(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut tx = self.begin_immediate().await?;
        let Some(current_rev) =
            sqlx::query_scalar::<_, i64>("SELECT revision FROM federation_issuers_v1 WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
        else {
            return Ok(false);
        };
        let current_rev = i64_to_u64(current_rev, "federation_issuer.revision")?;
        if current_rev != expected_revision {
            return Err(revision_conflict("federation issuer", current_rev));
        }

        // The foreign keys drop the issuer from the choice; count that change.
        sqlx::query(
            "UPDATE federation_connect_v1 SET revision = revision + 1 WHERE default_issuer_id = ?1 OR EXISTS (SELECT 1 FROM federation_connect_hidden_v1 WHERE issuer_id = ?1)",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let result = sqlx::query("DELETE FROM federation_issuers_v1 WHERE id = ? AND revision = ?")
            .bind(id)
            .bind(u64_to_i64(expected_revision, "federation_issuer.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlite_federation_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Conflict {
                message: "federation issuer revision conflict".to_owned(),
            });
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn get_federation_connect(&self) -> StorageResult<FederationConnectRecord> {
        let mut conn = self.pool().acquire().await.map_err(map_sqlx_error)?;
        read_connect(&mut conn).await
    }

    async fn update_federation_connect(
        &self,
        expected_revision: u64,
        choice: FederationConnectChoice,
    ) -> StorageResult<FederationConnectChange> {
        choice.validate()?;
        let mut tx = self.begin_immediate().await?;
        let current = read_connect(&mut tx).await?;
        if current.revision != expected_revision {
            return Err(revision_conflict("federation connect", current.revision));
        }
        let unknown: Option<String> = sqlx::query_scalar(
            "SELECT value FROM json_each(?) WHERE value NOT IN (SELECT id FROM federation_issuers_v1) LIMIT 1",
        )
        .bind(serde_json::to_string(&choice.issuer_ids())?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        if let Some(id) = unknown {
            return Err(choice.unknown_issuer(&id));
        }
        sqlx::query(
            "UPDATE federation_connect_v1 SET default_issuer_id = ?, revision = revision + 1 WHERE id = 1",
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
            "INSERT INTO federation_connect_hidden_v1 (issuer_id) SELECT value FROM json_each(?)",
        )
        .bind(serde_json::to_string(&choice.hidden_issuer_ids)?)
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

    // Audience integrity is checked in the same write transaction as each rule.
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
        let now = u64_to_i64(now_unix_secs, "federation_rule.created_at")?;
        let jit_template_json = input
            .jit_template
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let ttl = u64_to_i64(input.token_ttl_secs, "federation_rule.token_ttl_secs")?;

        let mut tx = self.begin_immediate().await?;
        validate_rule_audiences(&mut tx, &input.issuer_id, &mut input.match_claims).await?;
        let match_claims_json = serde_json::to_string(&input.match_claims)?;
        if let Some(principal_id) = input.target_principal_id {
            ensure_live_principal_in_tx(&mut tx, principal_id).await?;
        }
        let row = sqlx::query(
            "INSERT INTO federation_rules_v1 (id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?) RETURNING id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(id)
        .bind(input.issuer_id)
        .bind(input.name)
        .bind(match_claims_json)
        .bind(mapping_mode_to_str(input.mapping_mode))
        .bind(input.target_principal_id.map(|u| u.to_string()))
        .bind(jit_template_json)
        .bind(ttl)
        .bind(input.enabled)
        .bind(input.seeded_by_config)
        .bind(now)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let record = rule_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn get_federation_rule(&self, id: &str) -> StorageResult<Option<FederationRuleRecord>> {
        let row = sqlx::query(
            "SELECT id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.pool())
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
                    "SELECT id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE issuer_id = ? ORDER BY name ASC, id ASC",
                )
                .bind(issuer_id)
                .fetch_all(self.pool())
                .await
                .map_err(map_sqlx_error)?
            }
            None => {
                sqlx::query(
                    "SELECT id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 ORDER BY issuer_id ASC, name ASC, id ASC",
                )
                .fetch_all(self.pool())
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
        let now = u64_to_i64(now_unix_secs, "federation_rule.updated_at")?;
        let mut tx = self.begin_immediate().await?;
        let Some(existing_row) = sqlx::query(
            "SELECT id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at FROM federation_rules_v1 WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            return Ok(None);
        };
        let current = rule_from_row(existing_row)?;
        if current.revision != expected_revision {
            return Err(revision_conflict("federation rule", current.revision));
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
        let match_claims_json = serde_json::to_string(&match_claims)?;
        let jit_template_json = jit_template
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let ttl = u64_to_i64(token_ttl_secs, "federation_rule.token_ttl_secs")?;

        let row = sqlx::query(
            "UPDATE federation_rules_v1 SET name = ?, match_claims_json = ?, mapping_mode = ?, target_principal_id = ?, jit_template_json = ?, token_ttl_secs = ?, enabled = ?, seeded_by_config = ?, revision = revision + 1, updated_at = ? WHERE id = ? AND revision = ? RETURNING id, issuer_id, name, match_claims_json, mapping_mode, target_principal_id, jit_template_json, token_ttl_secs, enabled, seeded_by_config, revision, created_at, updated_at",
        )
        .bind(name)
        .bind(match_claims_json)
        .bind(mapping_mode_to_str(mapping_mode))
        .bind(target_principal_id.map(|u| u.to_string()))
        .bind(jit_template_json)
        .bind(ttl)
        .bind(enabled)
        .bind(seeded_by_config)
        .bind(now)
        .bind(id)
        .bind(u64_to_i64(expected_revision, "federation_rule.revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let Some(row) = row else {
            return Err(StorageError::Conflict {
                message: "federation rule revision conflict".to_owned(),
            });
        };
        let record = rule_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn delete_federation_rule(
        &self,
        id: &str,
        expected_revision: u64,
    ) -> StorageResult<bool> {
        let mut tx = self.begin_immediate().await?;
        let Some(current_rev) =
            sqlx::query_scalar::<_, i64>("SELECT revision FROM federation_rules_v1 WHERE id = ?")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(map_sqlx_error)?
        else {
            return Ok(false);
        };
        let current_rev = i64_to_u64(current_rev, "federation_rule.revision")?;
        if current_rev != expected_revision {
            return Err(revision_conflict("federation rule", current_rev));
        }

        let result = sqlx::query("DELETE FROM federation_rules_v1 WHERE id = ? AND revision = ?")
            .bind(id)
            .bind(u64_to_i64(expected_revision, "federation_rule.revision")?)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlite_federation_error)?;
        if result.rows_affected() == 0 {
            return Err(StorageError::Conflict {
                message: "federation rule revision conflict".to_owned(),
            });
        }
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(true)
    }

    async fn get_external_identity(
        &self,
        authority: &str,
        subject: &str,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>> {
        let row = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE authority = ? AND subject = ?",
        )
        .bind(authority)
        .bind(subject)
        .fetch_optional(self.pool())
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
        let now = u64_to_i64(now_unix_secs, "external_identity.created_at")?;
        let id = Uuid::new_v4();
        let mut tx = self.begin_immediate().await?;
        ensure_live_principal_in_tx(&mut tx, principal_id).await?;
        let row = sqlx::query(
            "INSERT INTO principal_external_identities_v1 (id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(id.to_string())
        .bind(authority)
        .bind(subject)
        .bind(principal_id.to_string())
        .bind(issuer_id)
        .bind(rule_id)
        .bind(email_snapshot)
        .bind(now)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let record = external_identity_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn list_external_identities_for_principal(
        &self,
        principal_id: Uuid,
    ) -> StorageResult<Vec<PrincipalExternalIdentityRecord>> {
        let rows = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE principal_id = ? ORDER BY authority ASC, subject ASC",
        )
        .bind(principal_id.to_string())
        .fetch_all(self.pool())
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
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 ORDER BY last_seen_at DESC, id ASC LIMIT ? OFFSET ?",
        )
        .bind(usize_to_i64(limit, "external_identity.limit")?)
        .bind(usize_to_i64(offset, "external_identity.offset")?)
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(external_identity_from_row).collect()
    }

    async fn delete_external_identity(
        &self,
        id: Uuid,
    ) -> StorageResult<Option<PrincipalExternalIdentityRecord>> {
        let mut tx = self.begin_immediate().await?;
        let row = sqlx::query(
            "DELETE FROM principal_external_identities_v1 WHERE id = ? RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(id.to_string())
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let deleted = row.map(external_identity_from_row).transpose()?;
        if deleted.is_some() {
            sqlx::query(
                "INSERT INTO meta_v1 (key, value) VALUES ('federation_unlink_seq', '1') \
                 ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(meta_v1.value AS INTEGER) + 1 AS TEXT)",
            )
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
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
        let now = u64_to_i64(now_unix_secs, "jit_identity.now")?;

        let mut tx = self.begin_immediate().await?;
        if let Some(existing_row) = sqlx::query(
            "SELECT id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at FROM principal_external_identities_v1 WHERE authority = ? AND subject = ?",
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
                "UPDATE principal_external_identities_v1 SET last_seen_at = ?, email_snapshot = COALESCE(?, email_snapshot) WHERE id = ? RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
            )
            .bind(now)
            .bind(email_snapshot)
            .bind(identity.id.to_string())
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
        let identity_row = sqlx::query(
            "INSERT INTO principal_external_identities_v1 (id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id, authority, subject, principal_id, issuer_id, rule_id, email_snapshot, created_at, last_seen_at",
        )
        .bind(identity_id.to_string())
        .bind(authority)
        .bind(subject)
        .bind(principal.id.to_string())
        .bind(issuer_id)
        .bind(rule_id)
        .bind(email_snapshot)
        .bind(now)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let identity = external_identity_from_row(identity_row)?;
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
        .fetch_all(self.pool())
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
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?
        {
            return signing_key_from_row(row);
        }

        let now = u64_to_i64(now_unix_secs, "federation_signing_key.created_at")?;
        let mut tx = self.begin_immediate().await?;
        if let Some(row) = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 WHERE status = 'active' LIMIT 1",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        {
            return signing_key_from_row(row);
        }

        let row = sqlx::query(
            "INSERT INTO federation_signing_keys_v1 (kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at) VALUES (?, ?, ?, ?, 'active', ?) RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(candidate.kid)
        .bind(candidate.algorithm)
        .bind(candidate.public_key_b64)
        .bind(candidate.private_key_ciphertext)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let record = signing_key_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn rotate_federation_signing_key(
        &self,
        next_key: FederationSigningKeyCreate,
        now_unix_secs: u64,
    ) -> StorageResult<FederationSigningKeyRecord> {
        validate_signing_key_create(&next_key)?;
        let now = u64_to_i64(now_unix_secs, "federation_signing_key.rotated_at")?;
        let mut tx = self.begin_immediate().await?;
        sqlx::query(
            "UPDATE federation_signing_keys_v1 SET status = 'verify_only', rotated_at = ? WHERE status = 'active'",
        )
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;

        let row = sqlx::query(
            "INSERT INTO federation_signing_keys_v1 (kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at) VALUES (?, ?, ?, ?, 'active', ?) RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(next_key.kid)
        .bind(next_key.algorithm)
        .bind(next_key.public_key_b64)
        .bind(next_key.private_key_ciphertext)
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlite_federation_error)?;
        let record = signing_key_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn retire_federation_signing_key(
        &self,
        kid: &str,
        now_unix_secs: u64,
    ) -> StorageResult<Option<FederationSigningKeyRecord>> {
        let now = u64_to_i64(now_unix_secs, "federation_signing_key.retired_at")?;
        let mut tx = self.begin_immediate().await?;
        let Some(existing_row) = sqlx::query(
            "SELECT kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at FROM federation_signing_keys_v1 WHERE kid = ?",
        )
        .bind(kid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            return Ok(None);
        };
        let existing = signing_key_from_row(existing_row)?;
        match existing.status {
            SigningKeyStatus::Active => {
                return Err(StorageError::Conflict {
                    message: "cannot retire active federation signing key; rotate first".to_owned(),
                });
            }
            SigningKeyStatus::Retired => {
                return Ok(Some(existing));
            }
            SigningKeyStatus::VerifyOnly => {}
        }

        let row = sqlx::query(
            "UPDATE federation_signing_keys_v1 SET status = 'retired', retired_at = ? WHERE kid = ? RETURNING kid, algorithm, public_key_b64, private_key_ciphertext, status, created_at, rotated_at, retired_at",
        )
        .bind(now)
        .bind(kid)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = signing_key_from_row(row)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn federation_revision_fingerprint(&self) -> StorageResult<String> {
        let issuers = sqlx::query_as::<_, (String, i64, i64, bool)>(
            "SELECT id, revision, updated_at, enabled FROM federation_issuers_v1 ORDER BY id ASC",
        )
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        let rules = sqlx::query_as::<_, (String, String, i64, i64, bool)>(
            "SELECT id, issuer_id, revision, updated_at, enabled FROM federation_rules_v1 ORDER BY id ASC",
        )
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        let keys = sqlx::query_as::<_, (String, String, Option<i64>, Option<i64>)>(
            "SELECT kid, status, rotated_at, retired_at FROM federation_signing_keys_v1 ORDER BY kid ASC",
        )
        .fetch_all(self.pool())
        .await
        .map_err(map_sqlx_error)?;
        let unlink_seq = sqlx::query_scalar::<_, String>(
            "SELECT value FROM meta_v1 WHERE key = 'federation_unlink_seq'",
        )
        .fetch_optional(self.pool())
        .await
        .map_err(map_sqlx_error)?
        .unwrap_or_default();

        Ok(hash_federation_fingerprint(
            &issuers,
            &rules,
            &keys,
            &unlink_seq,
        ))
    }
}

async fn ensure_live_principal_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    principal_id: Uuid,
) -> StorageResult<()> {
    let exists = sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM principals_v1 WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(principal_id.to_string())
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
    tx: &mut Transaction<'_, Sqlite>,
    principal_id: Uuid,
) -> StorageResult<PrincipalRecord> {
    let Some(row) = sqlx::query(
        "SELECT id, name, kind, enabled, allowed_models, allowed_upstreams, default_limits, router_terminal_strategy, cache_keepalive_json, openai_oauth_compat_json, revision, created_at, updated_at, deleted_at FROM principals_v1 WHERE id = ? AND deleted_at IS NULL",
    )
    .bind(principal_id.to_string())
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
    tx: &mut Transaction<'_, Sqlite>,
    input: &PrincipalCreate,
    now: i64,
) -> StorageResult<PrincipalRecord> {
    let id = Uuid::new_v4();
    let allowed_models = serde_json::to_string(&input.allowed_models)?;
    let allowed_upstreams = serde_json::to_string(&input.allowed_upstreams)?;
    let default_limits = serde_json::to_string(&input.default_limits)?;
    let cache_keepalive_json = input
        .cache_keepalive
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    let openai_oauth_compat_json = input
        .openai_oauth_compat
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(serde_json::to_string)
        .transpose()?;

    let row = match try_insert_principal_row(
        tx,
        id,
        &input.name,
        input.kind,
        &allowed_models,
        &allowed_upstreams,
        &default_limits,
        cache_keepalive_json.as_deref(),
        openai_oauth_compat_json.as_deref(),
        now,
    )
    .await
    {
        Ok(row) => row,
        Err(StorageError::Conflict { .. }) => {
            let disambiguated = disambiguate_principal_name(&input.name, id);
            validate_identifier("principal.name", &disambiguated)?;
            try_insert_principal_row(
                tx,
                id,
                &disambiguated,
                input.kind,
                &allowed_models,
                &allowed_upstreams,
                &default_limits,
                cache_keepalive_json.as_deref(),
                openai_oauth_compat_json.as_deref(),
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
    tx: &mut Transaction<'_, Sqlite>,
    id: Uuid,
    name: &str,
    kind: PrincipalKind,
    allowed_models: &str,
    allowed_upstreams: &str,
    default_limits: &str,
    cache_keepalive_json: Option<&str>,
    openai_oauth_compat_json: Option<&str>,
    now: i64,
) -> StorageResult<SqliteRow> {
    sqlx::query(
        "INSERT INTO principals_v1 (id, name, kind, enabled, allowed_models, allowed_upstreams, default_limits, router_terminal_strategy, cache_keepalive_json, openai_oauth_compat_json, revision, created_at, updated_at) VALUES (?, ?, ?, 1, ?, ?, ?, 'first-pick', ?, ?, 0, ?, ?) RETURNING id, name, kind, enabled, allowed_models, allowed_upstreams, default_limits, router_terminal_strategy, cache_keepalive_json, openai_oauth_compat_json, revision, created_at, updated_at, deleted_at",
    )
    .bind(id.to_string())
    .bind(name)
    .bind(match kind {
        PrincipalKind::Machine => "machine",
        PrincipalKind::Human => "human",
        PrincipalKind::Admin => "admin",
    })
    .bind(allowed_models)
    .bind(allowed_upstreams)
    .bind(default_limits)
    .bind(cache_keepalive_json)
    .bind(openai_oauth_compat_json)
    .bind(now)
    .bind(now)
    .fetch_one(&mut **tx)
    .await
    .map_err(map_sqlite_federation_error)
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

async fn read_connect(conn: &mut sqlx::SqliteConnection) -> StorageResult<FederationConnectRecord> {
    let (default_issuer_id, hidden, revision): (Option<String>, String, i64) = sqlx::query_as(
        "SELECT default_issuer_id, (SELECT json_group_array(issuer_id) FROM federation_connect_hidden_v1), revision FROM federation_connect_v1 WHERE id = 1",
    )
    .fetch_one(conn)
    .await
    .map_err(map_sqlx_error)?;
    Ok(FederationConnectRecord {
        choice: FederationConnectChoice {
            default_issuer_id,
            hidden_issuer_ids: serde_json::from_str(&hidden)?,
        },
        revision: i64_to_u64(revision, "federation_connect.revision")?,
    })
}

fn issuer_from_row(row: SqliteRow) -> StorageResult<FederationIssuerRecord> {
    let audiences_json: String = row.try_get("audiences_json").map_err(map_sqlx_error)?;
    let revision: i64 = row.try_get("revision").map_err(map_sqlx_error)?;
    let created_at: i64 = row.try_get("created_at").map_err(map_sqlx_error)?;
    let updated_at: i64 = row.try_get("updated_at").map_err(map_sqlx_error)?;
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
        audiences: serde_json::from_str(&audiences_json)?,
        enabled: row.try_get("enabled").map_err(map_sqlx_error)?,
        seeded_by_config: row.try_get("seeded_by_config").map_err(map_sqlx_error)?,
        revision: i64_to_u64(revision, "federation_issuer.revision")?,
        created_at_unix_secs: i64_to_u64(created_at, "federation_issuer.created_at")?,
        updated_at_unix_secs: i64_to_u64(updated_at, "federation_issuer.updated_at")?,
    })
}

fn rule_from_row(row: SqliteRow) -> StorageResult<FederationRuleRecord> {
    let match_claims_json: String = row.try_get("match_claims_json").map_err(map_sqlx_error)?;
    let mapping_mode_raw: String = row.try_get("mapping_mode").map_err(map_sqlx_error)?;
    let target_principal_raw: Option<String> =
        row.try_get("target_principal_id").map_err(map_sqlx_error)?;
    let jit_template_json: Option<String> =
        row.try_get("jit_template_json").map_err(map_sqlx_error)?;
    let token_ttl_secs: i64 = row.try_get("token_ttl_secs").map_err(map_sqlx_error)?;
    let revision: i64 = row.try_get("revision").map_err(map_sqlx_error)?;
    let created_at: i64 = row.try_get("created_at").map_err(map_sqlx_error)?;
    let updated_at: i64 = row.try_get("updated_at").map_err(map_sqlx_error)?;

    let match_claims: FederationMatchClaims = serde_json::from_str(&match_claims_json)?;
    let target_principal_id = target_principal_raw
        .as_deref()
        .map(parse_uuid)
        .transpose()?;
    let jit_template = jit_template_json
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?;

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
        created_at_unix_secs: i64_to_u64(created_at, "federation_rule.created_at")?,
        updated_at_unix_secs: i64_to_u64(updated_at, "federation_rule.updated_at")?,
    })
}

fn external_identity_from_row(row: SqliteRow) -> StorageResult<PrincipalExternalIdentityRecord> {
    let id_raw: String = row.try_get("id").map_err(map_sqlx_error)?;
    let principal_id_raw: String = row.try_get("principal_id").map_err(map_sqlx_error)?;
    let created_at: i64 = row.try_get("created_at").map_err(map_sqlx_error)?;
    let last_seen_at: i64 = row.try_get("last_seen_at").map_err(map_sqlx_error)?;
    Ok(PrincipalExternalIdentityRecord {
        id: parse_uuid(&id_raw)?,
        authority: row.try_get("authority").map_err(map_sqlx_error)?,
        subject: row.try_get("subject").map_err(map_sqlx_error)?,
        principal_id: parse_uuid(&principal_id_raw)?,
        issuer_id: row.try_get("issuer_id").map_err(map_sqlx_error)?,
        rule_id: row.try_get("rule_id").map_err(map_sqlx_error)?,
        email_snapshot: row.try_get("email_snapshot").map_err(map_sqlx_error)?,
        created_at_unix_secs: i64_to_u64(created_at, "external_identity.created_at")?,
        last_seen_unix_secs: i64_to_u64(last_seen_at, "external_identity.last_seen_at")?,
    })
}

fn signing_key_from_row(row: SqliteRow) -> StorageResult<FederationSigningKeyRecord> {
    let status_raw: String = row.try_get("status").map_err(map_sqlx_error)?;
    let created_at: i64 = row.try_get("created_at").map_err(map_sqlx_error)?;
    let rotated_at: Option<i64> = row.try_get("rotated_at").map_err(map_sqlx_error)?;
    let retired_at: Option<i64> = row.try_get("retired_at").map_err(map_sqlx_error)?;
    Ok(FederationSigningKeyRecord {
        kid: row.try_get("kid").map_err(map_sqlx_error)?,
        algorithm: row.try_get("algorithm").map_err(map_sqlx_error)?,
        public_key_b64: row.try_get("public_key_b64").map_err(map_sqlx_error)?,
        private_key_ciphertext: row
            .try_get("private_key_ciphertext")
            .map_err(map_sqlx_error)?,
        status: SigningKeyStatus::from_db_str(&status_raw)?,
        created_at_unix_secs: i64_to_u64(created_at, "federation_signing_key.created_at")?,
        rotated_at_unix_secs: rotated_at
            .map(|v| i64_to_u64(v, "federation_signing_key.rotated_at"))
            .transpose()?,
        retired_at_unix_secs: retired_at
            .map(|v| i64_to_u64(v, "federation_signing_key.retired_at"))
            .transpose()?,
    })
}

fn parse_uuid(raw: &str) -> StorageResult<Uuid> {
    Uuid::parse_str(raw).map_err(|err| StorageError::Corrupted {
        message: format!("invalid uuid {raw} in sqlite storage: {err}"),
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

fn map_sqlite_federation_error(error: sqlx::Error) -> StorageError {
    if let Some(db_err) = error.as_database_error() {
        let code = db_err.code();
        if db_err.is_unique_violation()
            || db_err.is_foreign_key_violation()
            || code.as_deref() == Some("1811")
        {
            return StorageError::Conflict {
                message: db_err.message().to_owned(),
            };
        }
        if db_err.is_check_violation() || code.as_deref() == Some("275") {
            return StorageError::InvalidInput {
                field: "sqlite".to_owned(),
                reason: db_err.message().to_owned(),
            };
        }
    }
    map_sqlx_error(error)
}

fn revision_conflict(entity: &str, current_revision: u64) -> StorageError {
    StorageError::Conflict {
        message: format!("{entity} revision conflict; current revision is {current_revision}"),
    }
}

fn hash_federation_fingerprint(
    issuers: &[(String, i64, i64, bool)],
    rules: &[(String, String, i64, i64, bool)],
    keys: &[(String, String, Option<i64>, Option<i64>)],
    unlink_seq: &str,
) -> String {
    let mut hasher = Sha256::new();
    for (id, rev, updated_at, enabled) in issuers {
        hasher.update(b"I:");
        hasher.update(id.as_bytes());
        hasher.update(b":");
        hasher.update(rev.to_le_bytes());
        hasher.update(updated_at.to_le_bytes());
        hasher.update([u8::from(*enabled)]);
    }
    for (id, issuer_id, rev, updated_at, enabled) in rules {
        hasher.update(b"R:");
        hasher.update(id.as_bytes());
        hasher.update(b":");
        hasher.update(issuer_id.as_bytes());
        hasher.update(rev.to_le_bytes());
        hasher.update(updated_at.to_le_bytes());
        hasher.update([u8::from(*enabled)]);
    }
    for (kid, status, rotated_at, retired_at) in keys {
        hasher.update(b"K:");
        hasher.update(kid.as_bytes());
        hasher.update(b":");
        hasher.update(status.as_bytes());
        hasher.update(rotated_at.unwrap_or(-1).to_le_bytes());
        hasher.update(retired_at.unwrap_or(-1).to_le_bytes());
    }
    hasher.update(b"U:");
    hasher.update(unlink_seq.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn u64_to_i64(value: u64, field: &str) -> StorageResult<i64> {
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as sqlite integer"),
    })
}

fn i64_to_u64(value: i64, field: &str) -> StorageResult<u64> {
    u64::try_from(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is negative"),
    })
}

fn usize_to_i64(value: usize, field: &str) -> StorageResult<i64> {
    if value == usize::MAX {
        return Ok(i64::MAX);
    }
    i64::try_from(value).map_err(|_| StorageError::Fatal {
        message: format!("{field} cannot be represented as sqlite integer"),
    })
}
