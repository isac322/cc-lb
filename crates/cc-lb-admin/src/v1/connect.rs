//! What the Connect page needs to write a setup for somebody's own tool. Every
//! signed-in person may read it, so it must stay this small: no claims, target
//! principals or keys, and nothing about hidden or disabled providers.

use axum::{Json, extract::State, response::IntoResponse, routing::get};
use cc_lb_storage_api::{
    FederationIssuerRecord, FederationMappingMode, FederationRuleRecord, FederationStore,
    PrincipalStore, Storage, StorageResult,
};
use serde::Serialize;
use url::Url;

use super::federation::{storage_error, storage_unavailable};
use crate::{AdminState, rbac::routes::ProtectedRouter};

pub(crate) fn router() -> ProtectedRouter {
    ProtectedRouter::new().route("/admin/v1/connect", get(connect))
}

#[derive(Debug, Serialize)]
struct ConnectResponse {
    #[serde(skip_serializing_if = "Option::is_none")]
    public_proxy_url: Option<String>,
    proxy_keys_disabled: bool,
    has_principals: bool,
    federation_enabled: bool,
    #[serde(flatten)]
    sign_in: ConnectSignIn,
}

/// Empty while federation is switched off in the config.
#[derive(Debug, Default, Serialize)]
struct ConnectSignIn {
    default_issuer_id: Option<String>,
    issuers: Vec<ConnectIssuer>,
    rules: Vec<ConnectRule>,
}

#[derive(Debug, Serialize)]
struct ConnectIssuer {
    id: String,
    name: String,
    issuer_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    proxy_header: Option<String>,
    audiences: Vec<String>,
}

impl From<FederationIssuerRecord> for ConnectIssuer {
    fn from(record: FederationIssuerRecord) -> Self {
        Self {
            id: record.id,
            name: record.name,
            issuer_url: public_url(record.issuer_url),
            proxy_header: record.proxy_header,
            audiences: record.audiences,
        }
    }
}

/// Storage accepts userinfo, a query and a fragment, which may hold a secret.
/// Any other URL stays as it was written, because issuers compare byte by byte.
fn public_url(raw: String) -> String {
    let Ok(mut url) = Url::parse(&raw) else {
        return String::new();
    };
    if url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
    {
        return raw;
    }
    url.set_query(None);
    url.set_fragment(None);
    // Fails only for a URL without a host, which has no userinfo either.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.into()
}

#[derive(Debug, Serialize)]
struct ConnectRule {
    id: String,
    issuer_id: String,
    name: String,
    mapping_mode: FederationMappingMode,
    token_ttl_secs: u64,
}

impl From<FederationRuleRecord> for ConnectRule {
    fn from(record: FederationRuleRecord) -> Self {
        Self {
            id: record.id,
            issuer_id: record.issuer_id,
            name: record.name,
            mapping_mode: record.mapping_mode,
            token_ttl_secs: record.token_ttl_secs,
        }
    }
}

async fn connect(State(state): State<AdminState>) -> axum::response::Response {
    let Some(storage) = state.storage.as_deref() else {
        return storage_unavailable();
    };
    let federation_enabled = state.config.federation.enabled;
    let sign_in = async {
        if federation_enabled {
            read_sign_in(storage).await
        } else {
            Ok(ConnectSignIn::default())
        }
    };
    match tokio::try_join!(PrincipalStore::count(storage, false), sign_in) {
        Ok((principals, sign_in)) => Json(ConnectResponse {
            public_proxy_url: state.config.listener.normalized_public_proxy_url(),
            proxy_keys_disabled: state.config.proxy_keys.disabled,
            has_principals: principals > 0,
            federation_enabled,
            sign_in,
        })
        .into_response(),
        Err(error) => storage_error(error),
    }
}

async fn read_sign_in(storage: &dyn Storage) -> StorageResult<ConnectSignIn> {
    let (record, mut issuers, mut rules) = tokio::try_join!(
        FederationStore::get_federation_connect(storage),
        FederationStore::list_federation_issuers(storage),
        FederationStore::list_federation_rules(storage, None),
    )?;
    let choice = record.choice;
    issuers.retain(|issuer| issuer.enabled && !choice.hidden_issuer_ids.contains(&issuer.id));
    let offered = |id: &String| issuers.iter().any(|issuer| issuer.id == *id);
    rules.retain(|rule| rule.enabled && offered(&rule.issuer_id));
    let default_issuer_id = choice.default_issuer_id.filter(offered);
    Ok(ConnectSignIn {
        default_issuer_id,
        issuers: issuers.into_iter().map(Into::into).collect(),
        rules: rules.into_iter().map(Into::into).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issuer_url_is_shown_without_userinfo_query_and_fragment() {
        let shown = |issuer_url: &str| {
            ConnectIssuer::from(FederationIssuerRecord {
                id: "one".into(),
                name: "one".into(),
                issuer_url: issuer_url.into(),
                jwks_uri: None,
                inline_jwks: None,
                proxy_header: None,
                fallback_subject_claim: None,
                audiences: Vec::new(),
                enabled: true,
                seeded_by_config: false,
                revision: 0,
                created_at_unix_secs: 0,
                updated_at_unix_secs: 0,
            })
            .issuer_url
        };
        for ordinary in [
            "https://idp.example.com",
            "https://idp.example.com/",
            "https://IdP.example.com:443/realms/a%2Fb",
            "https://idp.example.com/realms/a/",
            "http://127.0.0.1:8080/@team",
        ] {
            assert_eq!(shown(ordinary), ordinary);
        }
        for (stored, expected) in [
            (
                "https://me:pw@idp.example.com/a",
                "https://idp.example.com/a",
            ),
            (
                "https://token@idp.example.com/a/",
                "https://idp.example.com/a/",
            ),
            ("https://:pw@idp.example.com/a", "https://idp.example.com/a"),
            (
                "https:me:p%40w@idp.example.com/a",
                "https://idp.example.com/a",
            ),
            (
                "https://idp.example.com/a?key=s",
                "https://idp.example.com/a",
            ),
            (
                "https://idp.example.com/a#key=s",
                "https://idp.example.com/a",
            ),
            (
                "https://me:pw@idp.example.com:8443/a?key=s#t",
                "https://idp.example.com:8443/a",
            ),
        ] {
            assert_eq!(shown(stored), expected, "{stored}");
        }
    }
}
