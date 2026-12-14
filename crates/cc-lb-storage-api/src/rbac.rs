//! Admin RBAC policy storage (ADR 0018).
//!
//! Storage owns durability, the policy write lock and row-level constraints.
//! Every authorization rule (catalog, aliases, possession, standing managers,
//! eligibility, mode transitions, fences) lives in `cc-lb-admin` and runs as a
//! pure planner over a [`RbacSnapshot`] that storage reads *after* taking the
//! policy write lock. Storage then applies the returned [`RbacWritePlan`] and
//! its audit rows in the same transaction.

use std::str::FromStr;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::{AuditEntry, StorageError, StorageResult};

/// Authority reserved for verified break-glass identities, which never enroll.
pub const RBAC_BREAK_GLASS_AUTHORITY: &str = "static-token";

/// Stable ID of the built-in read-only role.
pub const RBAC_BUILTIN_VIEWER_ID: &str = "builtin:viewer";
/// Stable ID of the built-in administrator role.
pub const RBAC_BUILTIN_ADMIN_ID: &str = "builtin:admin";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RbacMode {
    Off,
    Shadow,
    Enforce,
}

impl RbacMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
            Self::Enforce => "enforce",
        }
    }
}

impl FromStr for RbacMode {
    type Err = StorageError;

    fn from_str(value: &str) -> StorageResult<Self> {
        match value {
            "off" => Ok(Self::Off),
            "shadow" => Ok(Self::Shadow),
            "enforce" => Ok(Self::Enforce),
            _ => Err(StorageError::Corrupted {
                message: "invalid stored RBAC mode".into(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RbacRoleKind {
    Builtin,
    Custom,
}

impl RbacRoleKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Custom => "custom",
        }
    }
}

impl FromStr for RbacRoleKind {
    type Err = StorageError;

    fn from_str(value: &str) -> StorageResult<Self> {
        match value {
            "builtin" => Ok(Self::Builtin),
            "custom" => Ok(Self::Custom),
            _ => Err(StorageError::Corrupted {
                message: "invalid stored RBAC role kind".into(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RbacActorKind {
    Human,
    Service,
}

impl RbacActorKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::Service => "service",
        }
    }
}

impl FromStr for RbacActorKind {
    type Err = StorageError;

    fn from_str(value: &str) -> StorageResult<Self> {
        match value {
            "human" => Ok(Self::Human),
            "service" => Ok(Self::Service),
            _ => Err(StorageError::Corrupted {
                message: "invalid stored RBAC actor kind".into(),
            }),
        }
    }
}

/// The singleton `rbac_settings` row (`id = 1`). Seeded by migration as
/// `(off, null, etag 0, epoch 0, fingerprint null)`, so it always exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacSettingsRow {
    pub mode: RbacMode,
    pub default_role_id: Option<String>,
    pub etag: u64,
    pub catalog_epoch: u64,
    /// Null only before the first admin initialization.
    pub admission_profile_fingerprint: Option<String>,
}

/// A staged built-in release proposal. Never joined for authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacPendingProposal {
    pub release: String,
    pub epoch: u64,
    /// Sorted, deduplicated. May be empty.
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacRoleRow {
    pub id: String,
    pub key: String,
    pub name: String,
    pub kind: RbacRoleKind,
    pub etag: u64,
    /// The adopted list, sorted and deduplicated.
    pub permissions: Vec<String>,
    /// Built-ins only.
    pub pending: Option<RbacPendingProposal>,
    pub created_at_unix_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacActorRow {
    pub id: String,
    pub authority: String,
    pub subject: String,
    pub kind: RbacActorKind,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub first_seen_at_unix_secs: u64,
    pub disabled_at_unix_secs: Option<u64>,
    /// Covers actor status and its live binding set.
    pub etag: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacBindingRow {
    pub id: String,
    pub actor_id: String,
    pub role_id: String,
    pub created_at_unix_secs: u64,
}

/// The whole live policy, read in one transaction. Roles and bindings are
/// live rows only (`deleted_at IS NULL`). Actors include disabled tombstones;
/// actor rows are never deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacSnapshot {
    pub settings: RbacSettingsRow,
    pub roles: Vec<RbacRoleRow>,
    pub actors: Vec<RbacActorRow>,
    pub bindings: Vec<RbacBindingRow>,
}

/// One row operation. Storage bumps etags itself:
/// - role etag on `ReplaceRole`, `SetPending`, `SoftDeleteRole`;
/// - actor etag on `UpdateActor` and whenever one of its bindings is inserted
///   or soft-deleted (including by `SoftDeleteRole`);
/// - settings etag on `UpdateSettings`.
///
/// Planners never pass expected etags: the snapshot was read under the lock,
/// so the planner compares the caller's precondition against it directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RbacWriteOp {
    UpdateSettings {
        mode: Option<RbacMode>,
        /// `Some(None)` clears the default.
        default_role_id: Option<Option<String>>,
        catalog_epoch: Option<u64>,
        admission_profile_fingerprint: Option<String>,
    },
    InsertRole {
        id: String,
        key: String,
        name: String,
        kind: RbacRoleKind,
        permissions: Vec<String>,
    },
    /// Replaces name and/or the adopted list. Built-in Apply also clears the
    /// pending proposal via a separate `SetPending { proposal: None }`.
    ReplaceRole {
        role_id: String,
        name: Option<String>,
        permissions: Option<Vec<String>>,
    },
    SetPending {
        role_id: String,
        proposal: Option<RbacPendingProposal>,
    },
    /// Soft-deletes a custom role and every live binding of it.
    SoftDeleteRole {
        role_id: String,
    },
    InsertActor {
        id: String,
        authority: String,
        subject: String,
        kind: RbacActorKind,
        email: Option<String>,
        display_name: Option<String>,
    },
    UpdateActor {
        actor_id: String,
        /// `Some(true)` disables (and the planner also soft-deletes the
        /// actor's live bindings); `Some(false)` re-enables without restoring
        /// grants.
        disabled: Option<bool>,
    },
    InsertBinding {
        id: String,
        actor_id: String,
        role_id: String,
    },
    SoftDeleteBinding {
        binding_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct RbacWritePlan {
    /// Applied in order inside the locked transaction.
    pub ops: Vec<RbacWriteOp>,
    /// Inserted into `audit_log_v1` in the same transaction. A failed audit
    /// insert rolls back every op.
    pub audit: Vec<AuditEntry>,
}

/// A planner's refusal. `code` is a stable snake_case reason the admin layer
/// maps to an HTTP status; storage only transports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RbacRejection {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: JsonValue,
}

pub type RbacPlanner<'a> =
    &'a (dyn Fn(&RbacSnapshot) -> Result<RbacWritePlan, RbacRejection> + Send + Sync);

/// The per-request authorization read: one primary statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RbacRequestView {
    pub settings: RbacSettingsRow,
    pub actor: Option<RbacActorRow>,
    /// Union of the adopted permissions of every live role reached through a
    /// live binding of a non-disabled actor. Sorted, deduplicated. Empty when
    /// the actor is unknown or disabled. Pending proposals never contribute.
    pub permissions: Vec<String>,
}

#[async_trait]
pub trait RbacStore: Send + Sync {
    /// Consistent read of the whole live policy (primary, no cache).
    async fn rbac_snapshot(&self) -> StorageResult<RbacSnapshot>;

    /// Hot-path authorization read for one verified identity.
    /// [`RBAC_BREAK_GLASS_AUTHORITY`] reads only settings and ignores the subject.
    async fn rbac_request_view(
        &self,
        authority: &str,
        subject: &str,
    ) -> StorageResult<RbacRequestView>;

    /// The only RBAC write path. Begins the policy write transaction
    /// (Postgres: `READ COMMITTED` then `SELECT ... FROM rbac_settings WHERE
    /// id = 1 FOR UPDATE`; SQLite: `BEGIN IMMEDIATE`), reads a fresh snapshot
    /// with separate statements after the lock, calls `planner`, and on `Ok`
    /// applies the ops and audit rows and commits. On `Err` it rolls back and
    /// returns the rejection. Constraint violations (partial unique indexes,
    /// `ON DELETE RESTRICT`) map to `StorageError::Conflict`. Returns the
    /// committed post-write snapshot.
    async fn rbac_write(
        &self,
        planner: RbacPlanner<'_>,
        now_unix_secs: u64,
    ) -> StorageResult<Result<RbacSnapshot, RbacRejection>>;
}
