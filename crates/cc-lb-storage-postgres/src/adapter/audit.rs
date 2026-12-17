use async_trait::async_trait;
use cc_lb_storage_api::{
    AUDIT_CATEGORY_SQL, AuditCategory, AuditCursor, AuditEntry, AuditPage, AuditPageEntry,
    AuditPageQuery, AuditQueryScope, AuditStore, POSTGRES_AUDIT_ACTION_NAME_SQL, StorageError,
    StorageResult,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{Postgres, QueryBuilder, Row, postgres::PgRow};

use crate::{
    adapter::{
        PostgresStorage, datetime_to_unix_secs, i32_to_u16, i64_to_u64, u64_to_i64,
        unix_secs_to_datetime, unix_secs_to_datetime_opt,
    },
    error_map::map_sqlx_error,
};

const KEY_SEQUENCE_SCALE: u64 = 1_000_000;

const AUDIT_COLUMNS: &str = "ts, request_id, principal_id, route, upstream, model, status, \
    input_tokens, output_tokens, duration_ms, agent_label, api_key_id, cost_usd_micros, \
    limit_violation, admin_action, actor, actor_authority, actor_subject, actor_kind, \
    actor_email, payload";

struct AuditInsertRow<'a> {
    ts: DateTime<Utc>,
    request_id: &'a str,
    principal_id: &'a str,
    route: &'a str,
    upstream: &'a str,
    model: Option<&'a str>,
    status: i32,
    input_tokens: i64,
    output_tokens: i64,
    duration_ms: i64,
    agent_label: Option<&'a str>,
    api_key_id: Option<&'a str>,
    cost_usd_micros: Option<i64>,
    limit_violation: Option<&'a str>,
    admin_action: Option<&'a str>,
    actor: Option<&'a str>,
    actor_authority: Option<&'a str>,
    actor_subject: Option<&'a str>,
    actor_kind: Option<&'a str>,
    actor_email: Option<&'a str>,
    payload: Option<Vec<u8>>,
}

#[async_trait]
impl AuditStore for PostgresStorage {
    async fn append_audit(&self, entry: &AuditEntry) -> StorageResult<()> {
        insert_audit_entry(&self.pool, entry, map_sqlx_error).await
    }

    async fn append_audit_entries(&self, entries: &[AuditEntry]) -> StorageResult<()> {
        if entries.is_empty() {
            return Ok(());
        }

        let rows = entries
            .iter()
            .map(audit_insert_row)
            .collect::<StorageResult<Vec<_>>>()?;

        let mut query_builder = QueryBuilder::<Postgres>::new(
            "INSERT INTO audit_log_v1 (ts, request_id, principal_id, route, upstream, model, status, input_tokens, output_tokens, duration_ms, agent_label, api_key_id, cost_usd_micros, limit_violation, admin_action, actor, actor_authority, actor_subject, actor_kind, actor_email, payload) ",
        );
        query_builder.push_values(rows.iter(), |mut values, row| {
            values
                .push_bind(row.ts)
                .push_bind(row.request_id)
                .push_bind(row.principal_id)
                .push_bind(row.route)
                .push_bind(row.upstream)
                .push_bind(row.model)
                .push_bind(row.status)
                .push_bind(row.input_tokens)
                .push_bind(row.output_tokens)
                .push_bind(row.duration_ms)
                .push_bind(row.agent_label)
                .push_bind(row.api_key_id)
                .push_bind(row.cost_usd_micros)
                .push_bind(row.limit_violation)
                .push_bind(row.admin_action)
                .push_bind(row.actor)
                .push_bind(row.actor_authority)
                .push_bind(row.actor_subject)
                .push_bind(row.actor_kind)
                .push_bind(row.actor_email)
                .push_bind(row.payload.as_deref());
        });

        query_builder
            .build()
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;

        Ok(())
    }

    async fn query_audit_by_actor(
        &self,
        authority: &str,
        subject: &str,
        since: u64,
        until: u64,
        limit: usize,
    ) -> StorageResult<Vec<AuditEntry>> {
        if limit == 0 || until < since {
            return Ok(Vec::new());
        }
        let Some(since) = unix_secs_to_datetime_opt(since) else {
            return Ok(Vec::new());
        };
        let until = unix_secs_to_datetime_opt(until);

        let rows = sqlx::query(
            "SELECT ts, request_id, principal_id, route, upstream, model, status, input_tokens, output_tokens, duration_ms, agent_label, api_key_id, cost_usd_micros, limit_violation, admin_action, actor, actor_authority, actor_subject, actor_kind, actor_email, payload FROM audit_log_v1 WHERE ts >= $1 AND ($2::timestamptz IS NULL OR ts <= $2) AND actor_authority = $3 AND actor_subject = $4 ORDER BY seq ASC LIMIT $5",
        )
        .bind(since)
        .bind(until)
        .bind(authority)
        .bind(subject)
        .bind(u64_to_i64(limit as u64, "audit limit")?)
        .fetch_all(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        rows.into_iter().map(row_to_audit_entry).collect()
    }

    async fn query_recent_audit(
        &self,
        scope: AuditQueryScope<'_>,
        since: u64,
        until: u64,
        limit: usize,
        admin_only: bool,
    ) -> StorageResult<Vec<AuditEntry>> {
        self.recent_audit_rows(
            AuditPageQuery {
                scope,
                since,
                until,
                limit,
                admin_only,
                category: None,
                before: None,
            },
            false,
        )
        .await?
        .into_iter()
        .map(row_to_audit_entry)
        .collect()
    }

    async fn query_audit_page(&self, query: AuditPageQuery<'_>) -> StorageResult<AuditPage> {
        let mut rows = self.recent_audit_rows(query, true).await?;
        let next_id = if rows.len() > query.limit {
            rows.pop();
            rows.last()
                .map(|row| row.try_get("seq"))
                .transpose()
                .map_err(map_sqlx_error)?
        } else {
            None
        };
        let entries = rows
            .into_iter()
            .map(|row| {
                let category =
                    AuditCategory::from_sql_str(row.try_get("category").map_err(map_sqlx_error)?)?;
                Ok(AuditPageEntry {
                    entry: row_to_audit_entry(row)?,
                    category,
                })
            })
            .collect::<StorageResult<Vec<_>>>()?;
        let next_cursor = next_id.zip(entries.last()).map(|(id, last)| AuditCursor {
            ts: last.entry.ts,
            id,
        });
        Ok(AuditPage {
            entries,
            next_cursor,
        })
    }

    async fn prune_audit_before(
        &self,
        cutoff_ts_x_1m: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        if batch_size == 0 {
            return Ok(0);
        }

        let cutoff_ts = cutoff_ts_x_1m / KEY_SEQUENCE_SCALE;
        let result = sqlx::query(
            "DELETE FROM audit_log_v1              WHERE seq IN (                 SELECT seq FROM audit_log_v1                 WHERE ts < $1                 ORDER BY seq ASC                 LIMIT $2             )",
        )
        .bind(unix_secs_to_datetime(cutoff_ts, "audit prune before cutoff")?)
        .bind(u64_to_i64(batch_size as u64, "audit prune before batch size")?)
        .execute(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(result.rows_affected())
    }
}

impl PostgresStorage {
    async fn recent_audit_rows(
        &self,
        page: AuditPageQuery<'_>,
        paginated: bool,
    ) -> StorageResult<Vec<PgRow>> {
        if page.limit == 0 || page.until < page.since {
            return Ok(Vec::new());
        }
        let Some(since) = unix_secs_to_datetime_opt(page.since) else {
            return Ok(Vec::new());
        };
        let limit = u64_to_i64(
            (page.limit as u64).saturating_add(u64::from(paginated)),
            "audit limit",
        )?;

        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query.push(AUDIT_COLUMNS);
        if paginated {
            query
                .push(", seq, category FROM (SELECT audit_rows.*, ")
                .push(AUDIT_CATEGORY_SQL)
                .push(" AS category FROM (SELECT ")
                .push(AUDIT_COLUMNS)
                .push(", seq, ")
                .push(POSTGRES_AUDIT_ACTION_NAME_SQL);
        }
        query
            .push(" FROM audit_log_v1 WHERE ts >= ")
            .push_bind(since);
        if let Some(until) = unix_secs_to_datetime_opt(page.until) {
            query.push(" AND ts <= ").push_bind(until);
        }
        match page.scope {
            AuditQueryScope::All => {}
            AuditQueryScope::Principal(principal_id) => {
                query.push(" AND principal_id = ").push_bind(principal_id);
            }
            AuditQueryScope::Actor { authority, subject } => {
                query
                    .push(" AND actor_authority = ")
                    .push_bind(authority)
                    .push(" AND actor_subject = ")
                    .push_bind(subject);
            }
            AuditQueryScope::AdminActionRoute { action, route } => {
                query
                    .push(" AND admin_action = ")
                    .push_bind(action)
                    .push(" AND route = ")
                    .push_bind(route);
            }
        }
        if page.admin_only || page.category.is_some() {
            query.push(" AND admin_action IS NOT NULL");
        }
        if let Some((ts, id)) = page
            .before
            .and_then(|before| unix_secs_to_datetime_opt(before.ts).map(|ts| (ts, before.id)))
        {
            query
                .push(" AND (ts, seq) < (")
                .push_bind(ts)
                .push(", ")
                .push_bind(id)
                .push(")");
        }
        if paginated {
            query.push(") AS audit_rows) AS categorized_audit");
            if let Some(category) = page.category {
                query
                    .push(" WHERE category = ")
                    .push_bind(category.as_sql_str());
            }
        }
        query
            .push(" ORDER BY ts DESC, seq DESC LIMIT ")
            .push_bind(limit)
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(map_sqlx_error)
    }
}

pub(super) async fn insert_audit_entry<'e, E>(
    executor: E,
    entry: &AuditEntry,
    map_error: impl FnOnce(sqlx::Error) -> StorageError,
) -> StorageResult<()>
where
    E: sqlx::Executor<'e, Database = Postgres>,
{
    let row = audit_insert_row(entry)?;
    sqlx::query(
        "INSERT INTO audit_log_v1 (ts, request_id, principal_id, route, upstream, model, status, input_tokens, output_tokens, duration_ms, agent_label, api_key_id, cost_usd_micros, limit_violation, admin_action, actor, actor_authority, actor_subject, actor_kind, actor_email, payload) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21)",
    )
    .bind(row.ts)
    .bind(row.request_id)
    .bind(row.principal_id)
    .bind(row.route)
    .bind(row.upstream)
    .bind(row.model)
    .bind(row.status)
    .bind(row.input_tokens)
    .bind(row.output_tokens)
    .bind(row.duration_ms)
    .bind(row.agent_label)
    .bind(row.api_key_id)
    .bind(row.cost_usd_micros)
    .bind(row.limit_violation)
    .bind(row.admin_action)
    .bind(row.actor)
    .bind(row.actor_authority)
    .bind(row.actor_subject)
    .bind(row.actor_kind)
    .bind(row.actor_email)
    .bind(row.payload)
    .execute(executor)
    .await
    .map_err(map_error)?;
    Ok(())
}

fn audit_insert_row(entry: &AuditEntry) -> StorageResult<AuditInsertRow<'_>> {
    Ok(AuditInsertRow {
        ts: unix_secs_to_datetime(entry.ts, "audit ts")?,
        request_id: &entry.request_id,
        principal_id: &entry.principal_id,
        route: &entry.route,
        upstream: &entry.upstream,
        model: entry.model.as_deref(),
        status: i32::from(entry.status),
        input_tokens: u64_to_i64(entry.input_tokens.unwrap_or(0), "audit input_tokens")?,
        output_tokens: u64_to_i64(entry.output_tokens.unwrap_or(0), "audit output_tokens")?,
        duration_ms: u64_to_i64(entry.duration_ms, "audit duration_ms")?,
        agent_label: entry.agent_label.as_deref(),
        api_key_id: entry.api_key_id.as_deref(),
        cost_usd_micros: entry
            .cost_usd_micros
            .map(|value| u64_to_i64(value, "audit cost_usd_micros"))
            .transpose()?,
        limit_violation: entry.limit_violation.as_deref(),
        admin_action: entry.admin_action.as_deref(),
        actor: entry.actor.as_deref(),
        actor_authority: entry.actor_authority.as_deref(),
        actor_subject: entry.actor_subject.as_deref(),
        actor_kind: entry.actor_kind.as_deref(),
        actor_email: entry.actor_email.as_deref(),
        payload: entry.payload.as_ref().map(serde_json::to_vec).transpose()?,
    })
}

fn row_to_audit_entry(row: PgRow) -> StorageResult<AuditEntry> {
    let ts = row
        .try_get::<DateTime<Utc>, _>("ts")
        .map_err(map_sqlx_error)?;
    let payload = row
        .try_get::<Option<Vec<u8>>, _>("payload")
        .map_err(map_sqlx_error)?
        .map(|payload| serde_json::from_slice::<Value>(&payload))
        .transpose()?;

    Ok(AuditEntry {
        ts: datetime_to_unix_secs(ts, "audit ts")?,
        request_id: row.try_get("request_id").map_err(map_sqlx_error)?,
        principal_id: row.try_get("principal_id").map_err(map_sqlx_error)?,
        route: row.try_get("route").map_err(map_sqlx_error)?,
        upstream: row.try_get("upstream").map_err(map_sqlx_error)?,
        model: row.try_get("model").map_err(map_sqlx_error)?,
        status: i32_to_u16(
            row.try_get("status").map_err(map_sqlx_error)?,
            "audit status",
        )?,
        input_tokens: Some(i64_to_u64(
            row.try_get("input_tokens").map_err(map_sqlx_error)?,
            "audit input_tokens",
        )?),
        output_tokens: Some(i64_to_u64(
            row.try_get("output_tokens").map_err(map_sqlx_error)?,
            "audit output_tokens",
        )?),
        duration_ms: i64_to_u64(
            row.try_get("duration_ms").map_err(map_sqlx_error)?,
            "audit duration_ms",
        )?,
        agent_label: row.try_get("agent_label").map_err(map_sqlx_error)?,
        api_key_id: row.try_get("api_key_id").map_err(map_sqlx_error)?,
        cost_usd_micros: row
            .try_get::<Option<i64>, _>("cost_usd_micros")
            .map_err(map_sqlx_error)?
            .map(|value| i64_to_u64(value, "audit cost_usd_micros"))
            .transpose()?,
        limit_violation: row.try_get("limit_violation").map_err(map_sqlx_error)?,
        admin_action: row.try_get("admin_action").map_err(map_sqlx_error)?,
        actor: row.try_get("actor").map_err(map_sqlx_error)?,
        actor_authority: row.try_get("actor_authority").map_err(map_sqlx_error)?,
        actor_subject: row.try_get("actor_subject").map_err(map_sqlx_error)?,
        actor_kind: row.try_get("actor_kind").map_err(map_sqlx_error)?,
        actor_email: row.try_get("actor_email").map_err(map_sqlx_error)?,
        payload,
    })
}
