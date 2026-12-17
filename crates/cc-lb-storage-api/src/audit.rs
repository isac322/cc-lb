use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::{StorageError, StorageResult};

/// Filters a recent-first audit query before its limit is applied.
#[derive(Debug, Clone, Copy)]
pub enum AuditQueryScope<'a> {
    /// Include every audit entry in the requested time range.
    All,
    /// Include entries for one principal.
    Principal(&'a str),
    /// Include entries attributed to one actor identity.
    Actor {
        /// Actor identity authority.
        authority: &'a str,
        /// Actor identity subject.
        subject: &'a str,
    },
    /// Include entries with an exact admin action and route.
    AdminActionRoute {
        /// Admin operation name.
        action: &'a str,
        /// Exact route recorded for the operation.
        route: &'a str,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct AuditPageQuery<'a> {
    pub scope: AuditQueryScope<'a>,
    pub since: u64,
    pub until: u64,
    pub limit: usize,
    pub admin_only: bool,
    pub category: Option<AuditCategory>,
    pub before: Option<AuditCursor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditCategory {
    Write,
    Read,
    Auth,
}

impl AuditCategory {
    #[doc(hidden)]
    pub const fn as_sql_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Read => "read",
            Self::Auth => "auth",
        }
    }

    #[doc(hidden)]
    pub fn from_sql_str(value: Option<&str>) -> StorageResult<Option<Self>> {
        match value {
            None => Ok(None),
            Some("write") => Ok(Some(Self::Write)),
            Some("read") => Ok(Some(Self::Read)),
            Some("auth") => Ok(Some(Self::Auth)),
            Some(value) => Err(StorageError::Corrupted {
                message: format!("unknown audit category: {value}"),
            }),
        }
    }
}

/// Shared by the SQL adapters. Match literal prefixes and suffixes, with auth
/// taking precedence over reads. NULL actions are not admin events.
#[doc(hidden)]
pub const AUDIT_CATEGORY_SQL: &str = "CASE
    WHEN action_name IS NULL THEN NULL
    WHEN substr(action_name, 1, 5) = 'auth_'
      OR substr(action_name, 1, 6) = 'authz_'
      OR substr(action_name, 1, 25) = 'federation_token_exchange' THEN 'auth'
    WHEN substr(action_name, length(action_name) - 4) IN ('_read', '_list', '_poll')
      OR substr(action_name, length(action_name) - 5) = '_query'
      OR substr(action_name, length(action_name) - 6) = '_export'
      OR substr(action_name, length(action_name) - 8) IN ('_download', '_validate') THEN 'read'
    ELSE 'write'
END";

macro_rules! audit_action_name_sql {
    ($position:literal) => {
        concat!(
            "CASE WHEN ",
            $position,
            " > 1 AND substr(admin_action, length(admin_action), 1) = ')' ",
            "THEN substr(admin_action, 1, ",
            $position,
            " - 1) ",
            "ELSE admin_action END AS action_name",
        )
    };
}

// Split only complete name(args) forms, at the first opening parenthesis.
#[doc(hidden)]
pub const SQLITE_AUDIT_ACTION_NAME_SQL: &str = audit_action_name_sql!("instr(admin_action, '(')");
#[doc(hidden)]
pub const POSTGRES_AUDIT_ACTION_NAME_SQL: &str =
    audit_action_name_sql!("strpos(admin_action, '(')");

/// Exclusive boundary for newest-first pagination, even when timestamps tie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditCursor {
    pub ts: u64,
    pub id: i64,
}

#[derive(Debug, Default)]
pub struct AuditPage {
    pub entries: Vec<AuditPageEntry>,
    pub next_cursor: Option<AuditCursor>,
}

#[derive(Debug, Serialize)]
pub struct AuditPageEntry {
    #[serde(flatten)]
    pub entry: AuditEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<AuditCategory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AuditEntry {
    pub ts: u64,
    pub request_id: String,
    pub principal_id: String,
    pub route: String,
    pub upstream: String,
    pub model: Option<String>,
    pub status: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    pub duration_ms: u64,
    pub agent_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd_micros: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_violation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_authority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AuditActorFields {
    pub actor: String,
    pub authority: String,
    pub subject: String,
    pub kind: String,
    pub email: Option<String>,
}

impl AuditActorFields {
    pub fn system(component: &str) -> Self {
        Self {
            actor: format!("system:{component}"),
            authority: "cc-lb".to_owned(),
            subject: component.to_owned(),
            kind: "system".to_owned(),
            email: None,
        }
    }
}
