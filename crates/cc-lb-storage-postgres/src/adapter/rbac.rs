use async_trait::async_trait;
use cc_lb_storage_api::{
    RBAC_BREAK_GLASS_AUTHORITY, RbacActorRow, RbacBindingRow, RbacMode, RbacPendingProposal,
    RbacPlanner, RbacRejection, RbacRequestView, RbacRoleRow, RbacSettingsRow, RbacSnapshot,
    RbacStore, RbacWriteOp, StorageError, StorageResult,
};
use sqlx::{Decode, PgConnection, Postgres, Row, Type, postgres::PgRow};

use super::{PostgresStorage, audit::insert_audit_entry, i64_to_u64, u64_to_i64};
use crate::error_map::map_sqlx_error;

const SELECT_SETTINGS: &str = "SELECT mode, default_role_id, etag, catalog_epoch, \
    admission_profile_fingerprint FROM rbac_settings WHERE id = 1";

#[async_trait]
impl RbacStore for PostgresStorage {
    async fn rbac_snapshot(&self) -> StorageResult<RbacSnapshot> {
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        let snapshot = read_snapshot(&mut tx).await?;
        tx.commit().await.map_err(map_sqlx_error)?;
        Ok(snapshot)
    }

    async fn rbac_request_view(
        &self,
        authority: &str,
        subject: &str,
    ) -> StorageResult<RbacRequestView> {
        if authority == RBAC_BREAK_GLASS_AUTHORITY {
            let row = sqlx::query(SELECT_SETTINGS)
                .fetch_one(&self.pool)
                .await
                .map_err(map_sqlx_error)?;
            return Ok(RbacRequestView {
                settings: settings_from_row(&row)?,
                actor: None,
                permissions: Vec::new(),
            });
        }

        let row = sqlx::query(
            "SELECT s.mode, s.default_role_id, s.etag, s.catalog_epoch, s.admission_profile_fingerprint,
                    a.id AS actor_id, a.authority, a.subject, a.kind AS actor_kind, a.email,
                    a.display_name, a.first_seen_at, a.disabled_at, a.etag AS actor_etag,
                    ARRAY(
                        SELECT DISTINCT p.permission COLLATE \"C\"
                        FROM rbac_role_bindings b
                        JOIN rbac_roles r ON r.id = b.role_id AND r.deleted_at IS NULL
                        JOIN rbac_role_permissions p ON p.role_id = r.id
                        WHERE b.actor_id = a.id AND b.deleted_at IS NULL AND a.disabled_at IS NULL
                        ORDER BY p.permission COLLATE \"C\"
                    ) AS permissions
             FROM rbac_settings s
             LEFT JOIN rbac_actors a ON a.authority = $1 AND a.subject = $2
             WHERE s.id = 1",
        )
        .bind(authority)
        .bind(subject)
        .fetch_one(&self.pool)
        .await
        .map_err(map_sqlx_error)?;

        Ok(RbacRequestView {
            settings: settings_from_row(&row)?,
            actor: column::<Option<String>>(&row, "actor_id")?
                .map(|id| actor_from_row(id, &row))
                .transpose()?,
            permissions: column(&row, "permissions")?,
        })
    }

    async fn rbac_write(
        &self,
        planner: RbacPlanner<'_>,
        now_unix_secs: u64,
    ) -> StorageResult<Result<RbacSnapshot, RbacRejection>> {
        let now = u64_to_i64(now_unix_secs, "RBAC write timestamp")?;
        let mut tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
            .execute(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        sqlx::query("SELECT id FROM rbac_settings WHERE id = 1 FOR UPDATE")
            .fetch_one(&mut *tx)
            .await
            .map_err(map_sqlx_error)?;
        // The locking statement's snapshot may predate the preceding writer's commit.
        let before = read_snapshot(&mut tx).await?;
        let plan = match planner(&before) {
            Ok(plan) => plan,
            Err(rejection) => {
                tx.rollback().await.map_err(map_sqlx_error)?;
                return Ok(Err(rejection));
            }
        };

        let changed = !plan.ops.is_empty();
        for op in plan.ops {
            apply_op(&mut tx, op, now).await?;
        }
        for entry in &plan.audit {
            insert_audit_entry(&mut *tx, entry, map_write_error).await?;
        }
        let after = if changed {
            read_snapshot(&mut tx).await?
        } else {
            before
        };
        tx.commit().await.map_err(map_write_error)?;
        Ok(Ok(after))
    }
}

async fn read_snapshot(conn: &mut PgConnection) -> StorageResult<RbacSnapshot> {
    let settings = sqlx::query(SELECT_SETTINGS)
        .fetch_one(&mut *conn)
        .await
        .map_err(map_sqlx_error)?;
    let roles = sqlx::query(
        "SELECT r.id, r.key, r.name, r.kind, r.etag, r.created_at, r.pending_release, r.pending_epoch,
                ARRAY(SELECT permission FROM rbac_role_permissions
                      WHERE role_id = r.id ORDER BY permission COLLATE \"C\") AS permissions,
                CASE WHEN r.pending_release IS NOT NULL THEN ARRAY(
                    SELECT permission FROM rbac_role_pending_permissions
                    WHERE role_id = r.id ORDER BY permission COLLATE \"C\"
                ) END AS pending_permissions
         FROM rbac_roles r WHERE r.deleted_at IS NULL ORDER BY r.id COLLATE \"C\"",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    let actors = sqlx::query(
        "SELECT id AS actor_id, authority, subject, kind AS actor_kind, email, display_name,
                first_seen_at, disabled_at, etag AS actor_etag FROM rbac_actors ORDER BY id COLLATE \"C\"",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;
    let bindings = sqlx::query(
        "SELECT id, actor_id, role_id, created_at FROM rbac_role_bindings
         WHERE deleted_at IS NULL ORDER BY id COLLATE \"C\"",
    )
    .fetch_all(&mut *conn)
    .await
    .map_err(map_sqlx_error)?;

    Ok(RbacSnapshot {
        settings: settings_from_row(&settings)?,
        roles: roles
            .iter()
            .map(role_from_row)
            .collect::<StorageResult<_>>()?,
        actors: actors
            .iter()
            .map(|row| actor_from_row(column(row, "actor_id")?, row))
            .collect::<StorageResult<_>>()?,
        bindings: bindings
            .iter()
            .map(|row| {
                Ok(RbacBindingRow {
                    id: column(row, "id")?,
                    actor_id: column(row, "actor_id")?,
                    role_id: column(row, "role_id")?,
                    created_at_unix_secs: unsigned_column(row, "created_at")?,
                })
            })
            .collect::<StorageResult<_>>()?,
    })
}

async fn apply_op(conn: &mut PgConnection, op: RbacWriteOp, now: i64) -> StorageResult<()> {
    match op {
        RbacWriteOp::UpdateSettings {
            mode,
            default_role_id,
            catalog_epoch,
            admission_profile_fingerprint,
        } => {
            sqlx::query(
                "UPDATE rbac_settings SET mode = COALESCE($1, mode),
                    default_role_id = CASE WHEN $2 THEN $3 ELSE default_role_id END,
                    catalog_epoch = COALESCE($4, catalog_epoch),
                    admission_profile_fingerprint = COALESCE($5, admission_profile_fingerprint),
                    etag = etag + 1 WHERE id = 1",
            )
            .bind(mode.map(RbacMode::as_str))
            .bind(default_role_id.is_some())
            .bind(default_role_id.flatten())
            .bind(
                catalog_epoch
                    .map(|epoch| u64_to_i64(epoch, "catalog_epoch"))
                    .transpose()?,
            )
            .bind(admission_profile_fingerprint)
            .execute(conn)
            .await
            .map_err(map_write_error)?;
        }
        RbacWriteOp::InsertRole {
            id,
            key,
            name,
            kind,
            permissions,
        } => {
            sqlx::query(
                "INSERT INTO rbac_roles (id, key, name, kind, etag, created_at)
                 VALUES ($1, $2, $3, $4, 0, $5)",
            )
            .bind(&id)
            .bind(key)
            .bind(name)
            .bind(kind.as_str())
            .bind(now)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            PermissionSet::Adopted
                .insert(conn, &id, &permissions)
                .await?;
        }
        RbacWriteOp::ReplaceRole {
            role_id,
            name,
            permissions,
        } => {
            let result = sqlx::query(
                "UPDATE rbac_roles SET name = COALESCE($1, name), etag = etag + 1
                 WHERE id = $2 AND deleted_at IS NULL",
            )
            .bind(name)
            .bind(&role_id)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            require_target(result.rows_affected(), "role")?;
            if let Some(permissions) = permissions {
                PermissionSet::Adopted
                    .replace(conn, &role_id, &permissions)
                    .await?;
            }
        }
        RbacWriteOp::SetPending { role_id, proposal } => {
            let (release, epoch, permissions) = match proposal {
                Some(proposal) => (
                    Some(proposal.release),
                    Some(u64_to_i64(proposal.epoch, "pending_epoch")?),
                    proposal.permissions,
                ),
                None => (None, None, Vec::new()),
            };
            let result = sqlx::query(
                "UPDATE rbac_roles SET pending_release = $1, pending_epoch = $2, etag = etag + 1
                 WHERE id = $3 AND deleted_at IS NULL",
            )
            .bind(release)
            .bind(epoch)
            .bind(&role_id)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            require_target(result.rows_affected(), "role")?;
            PermissionSet::Pending
                .replace(conn, &role_id, &permissions)
                .await?;
        }
        RbacWriteOp::SoftDeleteRole { role_id } => {
            let result = sqlx::query(
                "UPDATE rbac_roles SET deleted_at = $1, etag = etag + 1
                 WHERE id = $2 AND deleted_at IS NULL",
            )
            .bind(now)
            .bind(&role_id)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            require_target(result.rows_affected(), "role")?;
            sqlx::query(
                "UPDATE rbac_actors SET etag = etag + 1 WHERE id IN (
                     SELECT actor_id FROM rbac_role_bindings WHERE role_id = $1 AND deleted_at IS NULL
                 )",
            )
            .bind(&role_id)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            sqlx::query(
                "UPDATE rbac_role_bindings SET deleted_at = $1 WHERE role_id = $2 AND deleted_at IS NULL",
            )
            .bind(now)
            .bind(role_id)
            .execute(conn)
            .await
            .map_err(map_write_error)?;
        }
        RbacWriteOp::InsertActor {
            id,
            authority,
            subject,
            kind,
            email,
            display_name,
        } => {
            sqlx::query(
                "INSERT INTO rbac_actors (id, authority, subject, kind, email, display_name, first_seen_at, etag)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, 0)",
            )
            .bind(id)
            .bind(authority)
            .bind(subject)
            .bind(kind.as_str())
            .bind(email)
            .bind(display_name)
            .bind(now)
            .execute(conn)
            .await
            .map_err(map_write_error)?;
        }
        RbacWriteOp::UpdateActor { actor_id, disabled } => {
            let result = sqlx::query(
                "UPDATE rbac_actors SET etag = etag + 1,
                    disabled_at = CASE $1::boolean WHEN TRUE THEN $2 WHEN FALSE THEN NULL ELSE disabled_at END
                 WHERE id = $3",
            )
            .bind(disabled)
            .bind(now)
            .bind(actor_id)
            .execute(conn)
            .await
            .map_err(map_write_error)?;
            require_target(result.rows_affected(), "actor")?;
        }
        RbacWriteOp::InsertBinding {
            id,
            actor_id,
            role_id,
        } => {
            sqlx::query(
                "INSERT INTO rbac_role_bindings (id, actor_id, role_id, created_at)
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(id)
            .bind(&actor_id)
            .bind(role_id)
            .bind(now)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
            bump_actor_etag(conn, &actor_id).await?;
        }
        RbacWriteOp::SoftDeleteBinding { binding_id } => {
            let actor_id: String = sqlx::query_scalar(
                "UPDATE rbac_role_bindings SET deleted_at = $1
                 WHERE id = $2 AND deleted_at IS NULL RETURNING actor_id",
            )
            .bind(now)
            .bind(binding_id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(map_write_error)?
            .ok_or_else(|| missing_target("binding"))?;
            bump_actor_etag(conn, &actor_id).await?;
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum PermissionSet {
    Adopted,
    Pending,
}

impl PermissionSet {
    async fn replace(
        self,
        conn: &mut PgConnection,
        role_id: &str,
        permissions: &[String],
    ) -> StorageResult<()> {
        let sql = match self {
            Self::Adopted => "DELETE FROM rbac_role_permissions WHERE role_id = $1",
            Self::Pending => "DELETE FROM rbac_role_pending_permissions WHERE role_id = $1",
        };
        sqlx::query(sql)
            .bind(role_id)
            .execute(&mut *conn)
            .await
            .map_err(map_write_error)?;
        self.insert(conn, role_id, permissions).await
    }

    async fn insert(
        self,
        conn: &mut PgConnection,
        role_id: &str,
        permissions: &[String],
    ) -> StorageResult<()> {
        if permissions.is_empty() {
            return Ok(());
        }
        let sql = match self {
            Self::Adopted => {
                "INSERT INTO rbac_role_permissions (role_id, permission) SELECT $1, unnest($2::text[])"
            }
            Self::Pending => {
                "INSERT INTO rbac_role_pending_permissions (role_id, permission) SELECT $1, unnest($2::text[])"
            }
        };
        sqlx::query(sql)
            .bind(role_id)
            .bind(permissions)
            .execute(conn)
            .await
            .map_err(map_write_error)?;
        Ok(())
    }
}

async fn bump_actor_etag(conn: &mut PgConnection, actor_id: &str) -> StorageResult<()> {
    sqlx::query("UPDATE rbac_actors SET etag = etag + 1 WHERE id = $1")
        .bind(actor_id)
        .execute(conn)
        .await
        .map_err(map_write_error)?;
    Ok(())
}

fn require_target(rows: u64, target: &str) -> StorageResult<()> {
    if rows == 0 {
        return Err(missing_target(target));
    }
    Ok(())
}

fn missing_target(target: &str) -> StorageError {
    StorageError::Conflict {
        message: format!("RBAC {target} is not live"),
    }
}

fn map_write_error(error: sqlx::Error) -> StorageError {
    if let sqlx::Error::Database(db_error) = &error
        && db_error.code().is_some_and(|code| code.starts_with("23"))
    {
        return StorageError::Conflict {
            message: db_error.message().to_owned(),
        };
    }
    map_sqlx_error(error)
}

fn settings_from_row(row: &PgRow) -> StorageResult<RbacSettingsRow> {
    Ok(RbacSettingsRow {
        mode: column::<&str>(row, "mode")?.parse()?,
        default_role_id: column(row, "default_role_id")?,
        etag: unsigned_column(row, "etag")?,
        catalog_epoch: unsigned_column(row, "catalog_epoch")?,
        admission_profile_fingerprint: column(row, "admission_profile_fingerprint")?,
    })
}

fn role_from_row(row: &PgRow) -> StorageResult<RbacRoleRow> {
    let pending = if let Some(release) = column(row, "pending_release")? {
        Some(RbacPendingProposal {
            release,
            epoch: unsigned_column(row, "pending_epoch")?,
            permissions: column(row, "pending_permissions")?,
        })
    } else {
        None
    };
    Ok(RbacRoleRow {
        id: column(row, "id")?,
        key: column(row, "key")?,
        name: column(row, "name")?,
        kind: column::<&str>(row, "kind")?.parse()?,
        etag: unsigned_column(row, "etag")?,
        permissions: column(row, "permissions")?,
        pending,
        created_at_unix_secs: unsigned_column(row, "created_at")?,
    })
}

fn actor_from_row(id: String, row: &PgRow) -> StorageResult<RbacActorRow> {
    Ok(RbacActorRow {
        id,
        authority: column(row, "authority")?,
        subject: column(row, "subject")?,
        kind: column::<&str>(row, "actor_kind")?.parse()?,
        email: column(row, "email")?,
        display_name: column(row, "display_name")?,
        first_seen_at_unix_secs: unsigned_column(row, "first_seen_at")?,
        disabled_at_unix_secs: column::<Option<i64>>(row, "disabled_at")?
            .map(|value| i64_to_u64(value, "disabled_at"))
            .transpose()?,
        etag: unsigned_column(row, "actor_etag")?,
    })
}

fn column<'r, T: Decode<'r, Postgres> + Type<Postgres>>(
    row: &'r PgRow,
    name: &str,
) -> StorageResult<T> {
    row.try_get(name).map_err(map_sqlx_error)
}

fn unsigned_column(row: &PgRow, name: &str) -> StorageResult<u64> {
    i64_to_u64(column(row, name)?, name)
}
