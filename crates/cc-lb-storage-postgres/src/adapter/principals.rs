use async_trait::async_trait;
use cc_lb_domain::OpenaiOauthCompatOverride;
use cc_lb_domain::TerminalStrategy;
use cc_lb_storage_api::{
    BUILTIN_SUBSCRIPTION_PREFERENCE_ID, CacheKeepaliveConfig, PrincipalCreate, PrincipalKind,
    PrincipalRecord, PrincipalStore, PrincipalUpdate, StorageError, StorageResult,
    validate_identifier, validate_limits,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{AssertSqlSafe, Row};
use uuid::Uuid;

use crate::{
    adapter::{
        PostgresStorage, conflict, datetime_to_unix_secs, i64_to_u64, u64_to_i64,
        unix_secs_to_datetime,
    },
    error_map::map_sqlx_error,
};

#[async_trait]
impl PrincipalStore for PostgresStorage {
    async fn create(
        &self,
        input: PrincipalCreate,
        now_unix_secs: u64,
    ) -> StorageResult<PrincipalRecord> {
        validate_identifier("principal.name", &input.name)?;
        validate_limits("default_limits", &input.default_limits)?;
        let id = Uuid::new_v4();
        let now = unix_secs_to_datetime(now_unix_secs, "principal.now_unix_secs")?;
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
            .filter(|value| !value.is_empty())
            .map(serde_json::to_value)
            .transpose()?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "INSERT INTO principals_v1 (id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, revision, created_at, updated_at, cache_keepalive, openai_oauth_compat) VALUES ($1, $2, $3, $4, $5, $6, TRUE, 0, $7, $7, $8, $9) RETURNING *",
        )
        .bind(id)
        .bind(input.name)
        .bind(principal_kind_to_str(input.kind))
        .bind(allowed_models)
        .bind(&input.allowed_upstreams)
        .bind(default_limits)
        .bind(now)
        .bind(cache_keepalive)
        .bind(openai_oauth_compat)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query(
            "INSERT INTO plugin_chains_v2 (id, principal_id, slot, order_value, wasm_registry_id, config, revision) VALUES ($1, $2, 'router', $3, $4, '{}'::jsonb, 0)",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(0_i64)
        .bind(BUILTIN_SUBSCRIPTION_PREFERENCE_ID)
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let record = principal_from_row(row)?;
        notify_principal_changed(&mut tx, record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(record)
    }

    async fn get_by_id(&self, id: Uuid) -> StorageResult<Option<PrincipalRecord>> {
        let row = sqlx::query("SELECT id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat FROM principals_v1 WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        row.map(principal_from_row).transpose()
    }

    async fn get_by_name(&self, name: &str) -> StorageResult<Option<PrincipalRecord>> {
        let row = sqlx::query("SELECT id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat FROM principals_v1 WHERE name = $1 AND deleted_at IS NULL")
            .bind(name)
            .fetch_optional(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        row.map(principal_from_row).transpose()
    }

    async fn list(
        &self,
        offset: usize,
        limit: usize,
        include_deleted: bool,
    ) -> StorageResult<Vec<PrincipalRecord>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat FROM principals_v1 WHERE ($1 OR deleted_at IS NULL) ORDER BY name ASC OFFSET $2 LIMIT $3",
        )
        .bind(include_deleted)
        .bind(u64_to_i64(offset as u64, "principal.offset")?)
        .bind(u64_to_i64(limit as u64, "principal.limit")?)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        rows.into_iter().map(principal_from_row).collect()
    }

    async fn count(&self, include_deleted: bool) -> StorageResult<usize> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM principals_v1 WHERE ($1 OR deleted_at IS NULL)",
        )
        .bind(include_deleted)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;
        usize::try_from(count).map_err(|_| StorageError::Corrupted {
            message: format!("principal count {count} cannot be represented as usize"),
        })
    }

    async fn update(
        &self,
        id: Uuid,
        expected_revision: u64,
        update: PrincipalUpdate,
        now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        if let Some(name) = update.name.as_deref() {
            validate_identifier("principal.name", name)?;
        }
        if let Some(limits) = update.default_limits.as_deref() {
            validate_limits("default_limits", limits)?;
        }
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(row) = sqlx::query(
            "SELECT id, name, kind, allowed_models, allowed_upstreams, default_limits, enabled, deleted_at, revision, created_at, updated_at, router_terminal_strategy, cache_keepalive, openai_oauth_compat FROM principals_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let current = principal_from_row(row)?;
        if current.revision != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "stale postgres principal revision; current revision is {}",
                current.revision
            )));
        }
        let name = update.name.unwrap_or(current.name);
        let allowed_models = update.allowed_models.unwrap_or(current.allowed_models);
        let allowed_upstreams = update
            .allowed_upstreams
            .unwrap_or(current.allowed_upstreams);
        let default_limits = update.default_limits.unwrap_or(current.default_limits);
        let router_terminal_strategy = update
            .router_terminal_strategy
            .unwrap_or(current.router_terminal_strategy);
        let router_terminal_strategy = terminal_strategy_to_db_value(&router_terminal_strategy)?;
        let cache_keepalive = match update.cache_keepalive {
            Some(next) => next,
            None => current.cache_keepalive,
        };
        let cache_keepalive_value = cache_keepalive
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?;
        let openai_oauth_compat = match update.openai_oauth_compat {
            Some(next) => next,
            None => current.openai_oauth_compat,
        };
        let openai_oauth_compat_value = openai_oauth_compat
            .as_ref()
            .filter(|value| !value.is_empty())
            .map(serde_json::to_value)
            .transpose()?;
        let now = unix_secs_to_datetime(now_unix_secs, "principal.updated_at")?;
        let Some(row) = sqlx::query(
            "UPDATE principals_v1 SET name = $2, allowed_models = $3, allowed_upstreams = $4, default_limits = $5, router_terminal_strategy = $6, cache_keepalive = $7, openai_oauth_compat = $8, revision = revision + 1, updated_at = $9 WHERE id = $1 AND revision = $10 RETURNING *",
        )
        .bind(id)
        .bind(name)
        .bind(serde_json::to_value(allowed_models)?)
        .bind(&allowed_upstreams)
        .bind(serde_json::to_value(default_limits)?)
        .bind(router_terminal_strategy)
        .bind(cache_keepalive_value)
        .bind(openai_oauth_compat_value)
        .bind(now)
        .bind(u64_to_i64(expected_revision, "principal.revision")?)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("stale postgres principal revision"));
        };
        let record = principal_from_row(row)?;
        notify_principal_changed(&mut tx, record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }

    async fn set_enabled(
        &self,
        id: Uuid,
        expected_revision: u64,
        enabled: bool,
        now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        self.update_scalar(id, expected_revision, now_unix_secs, "enabled", enabled)
            .await
    }

    async fn soft_delete(
        &self,
        id: Uuid,
        expected_revision: u64,
        now_unix_secs: u64,
    ) -> StorageResult<Option<PrincipalRecord>> {
        let now = unix_secs_to_datetime(now_unix_secs, "principal.deleted_at")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let state: Option<(i64, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT revision, deleted_at FROM principals_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        let Some((current_revision, deleted_at)) = state else {
            tx.commit().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        if deleted_at.is_some() {
            return Err(conflict(
                "stale postgres principal revision; principal is already deleted",
            ));
        }
        let current = i64_to_u64(current_revision, "principal.revision")?;
        if current != expected_revision {
            return Err(conflict(format!(
                "stale postgres principal revision; current revision is {current}"
            )));
        }
        sqlx::query("DELETE FROM plugin_chains_v2 WHERE principal_id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let row = sqlx::query(
            "UPDATE principals_v1 SET deleted_at = $2, updated_at = $2, revision = revision + 1 WHERE id = $1 AND revision = $3 RETURNING *",
        )
        .bind(id)
        .bind(now)
        .bind(u64_to_i64(expected_revision, "principal.revision")?)
        .fetch_one(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        sqlx::query(
            "SELECT pg_notify('cclb_plugin_chain_changed', $1), pg_notify('cclb_principal_changed', $1)",
        )
        .bind(id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(map_sqlx_error)?;
        tx.commit().await.map_err(map_sqlx_error)?;
        principal_from_row(row).map(Some)
    }
}

impl PostgresStorage {
    async fn update_scalar(
        &self,
        id: Uuid,
        expected_revision: u64,
        now_unix_secs: u64,
        field: &str,
        enabled: bool,
    ) -> StorageResult<Option<PrincipalRecord>> {
        let now = unix_secs_to_datetime(now_unix_secs, "principal.updated_at")?;
        let sql = format!(
            "UPDATE principals_v1 SET {field} = $3, updated_at = $4, revision = revision + 1 WHERE id = $1 AND revision = $2 RETURNING *"
        );
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        let Some(current_revision) = sqlx::query_scalar::<_, i64>(
            "SELECT revision FROM principals_v1 WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Ok(None);
        };
        let current_revision = i64_to_u64(current_revision, "principal.revision")?;
        if current_revision != expected_revision {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict(format!(
                "stale postgres principal revision; current revision is {current_revision}"
            )));
        }
        let Some(row) = sqlx::query(AssertSqlSafe(sql))
            .bind(id)
            .bind(u64_to_i64(expected_revision, "principal.revision")?)
            .bind(enabled)
            .bind(now)
            .fetch_optional(&mut *tx)
            .await
            .map_err(map_sqlx_error)?
        else {
            tx.rollback().await.map_err(map_sqlx_error)?;
            return Err(conflict("stale postgres principal revision"));
        };
        let record = principal_from_row(row)?;
        notify_principal_changed(&mut tx, record.id).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(Some(record))
    }
}

/// Queues the principal-change notification inside the mutation's transaction
/// so it is delivered exactly when the change commits; a failure rolls back.
pub(crate) async fn notify_principal_changed(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
) -> StorageResult<()> {
    sqlx::query("SELECT pg_notify('cclb_principal_changed', $1)")
        .bind(id.to_string())
        .execute(&mut **tx)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

pub(crate) fn principal_from_row(row: sqlx::postgres::PgRow) -> StorageResult<PrincipalRecord> {
    let allowed_models: Value = row.try_get("allowed_models").map_err(map_sqlx_error)?;
    let allowed_upstreams: Vec<Uuid> = row.try_get("allowed_upstreams").map_err(map_sqlx_error)?;
    let default_limits: Value = row.try_get("default_limits").map_err(map_sqlx_error)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(map_sqlx_error)?;
    let updated_at: DateTime<Utc> = row.try_get("updated_at").map_err(map_sqlx_error)?;
    let deleted_at: Option<DateTime<Utc>> = row.try_get("deleted_at").map_err(map_sqlx_error)?;
    let router_terminal_strategy: String = row
        .try_get("router_terminal_strategy")
        .map_err(map_sqlx_error)?;
    let cache_keepalive_value: Option<Value> =
        row.try_get("cache_keepalive").map_err(map_sqlx_error)?;
    let cache_keepalive = cache_keepalive_value
        .map(serde_json::from_value::<CacheKeepaliveConfig>)
        .transpose()?;
    let openai_oauth_compat_value: Option<Value> =
        row.try_get("openai_oauth_compat").map_err(map_sqlx_error)?;
    let openai_oauth_compat = openai_oauth_compat_value
        .map(serde_json::from_value::<OpenaiOauthCompatOverride>)
        .transpose()?;
    Ok(PrincipalRecord {
        id: row.try_get("id").map_err(map_sqlx_error)?,
        name: row.try_get("name").map_err(map_sqlx_error)?,
        kind: principal_kind_from_str(
            row.try_get::<String, _>("kind")
                .map_err(map_sqlx_error)?
                .as_str(),
        )?,
        allowed_models: serde_json::from_value(allowed_models)?,
        allowed_upstreams,
        default_limits: serde_json::from_value(default_limits)?,
        enabled: row.try_get("enabled").map_err(map_sqlx_error)?,
        deleted_at_unix_secs: deleted_at
            .map(|value| datetime_to_unix_secs(value, "principal.deleted_at"))
            .transpose()?,
        revision: i64_to_u64(
            row.try_get("revision").map_err(map_sqlx_error)?,
            "principal.revision",
        )?,
        created_at_unix_secs: datetime_to_unix_secs(created_at, "principal.created_at")?,
        updated_at_unix_secs: datetime_to_unix_secs(updated_at, "principal.updated_at")?,
        router_terminal_strategy: terminal_strategy_from_db_value(&router_terminal_strategy)?,
        cache_keepalive,
        openai_oauth_compat,
    })
}

fn terminal_strategy_from_db_value(value: &str) -> StorageResult<TerminalStrategy> {
    serde_json::from_value(Value::String(value.to_owned())).map_err(|error| {
        StorageError::Corrupted {
            message: format!("invalid principal router_terminal_strategy {value}: {error}"),
        }
    })
}

fn terminal_strategy_to_db_value(strategy: &impl serde::Serialize) -> StorageResult<String> {
    match serde_json::to_value(strategy)? {
        Value::String(value) => Ok(value),
        value => Err(StorageError::Fatal {
            message: format!("router_terminal_strategy serialized to non-string value {value}"),
        }),
    }
}

fn principal_kind_to_str(kind: PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Machine => "machine",
        PrincipalKind::Human => "human",
        PrincipalKind::Admin => "admin",
    }
}

fn principal_kind_from_str(value: &str) -> StorageResult<PrincipalKind> {
    match value {
        "machine" => Ok(PrincipalKind::Machine),
        "human" => Ok(PrincipalKind::Human),
        "admin" => Ok(PrincipalKind::Admin),
        value => Err(StorageError::Corrupted {
            message: format!("invalid principal kind {value}"),
        }),
    }
}
