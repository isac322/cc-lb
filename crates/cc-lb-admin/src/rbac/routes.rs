use axum::{Router, http::Method, routing::MethodRouter};

use super::{
    catalog::{BINDINGS_READ, BINDINGS_WRITE, MANAGER, ROLES_READ, ROLES_WRITE},
    planner::ROLE_MUTATION,
};
use crate::AdminState;

#[derive(Clone, Copy)]
pub(crate) enum RouteRule {
    Session,
    Ordinary(&'static str),
    WithProjection {
        permission: &'static str,
        projection: &'static str,
    },
    Management(&'static [&'static str]),
    ModeTransition,
}

impl RouteRule {
    pub(crate) fn audit_permission(self) -> Option<&'static str> {
        match self {
            Self::Session => None,
            Self::Ordinary(name)
            | Self::WithProjection {
                permission: name, ..
            } => Some(name),
            Self::Management(names) => names.first().copied(),
            Self::ModeTransition => Some(MANAGER[0]),
        }
    }
}

type Route = (&'static str, &'static str, RouteRule);

macro_rules! route {
    ($method:ident $path:literal => $permission:literal) => {
        (
            stringify!($method),
            concat!("/admin/v1", $path),
            RouteRule::Ordinary($permission),
        )
    };
    ($method:ident $path:literal, $rule:expr) => {
        (stringify!($method), concat!("/admin/v1", $path), $rule)
    };
}

pub(crate) const UPSTREAM_ACCOUNT_READ: &str = "upstreams:read_account";

/// The optional projection was allowed under the same policy as its detail route.
#[derive(Clone, Copy)]
pub(crate) struct GrantedProjection(pub &'static str);

const ORDINARY_ROUTES: [Route; 122] = [
    route!(GET "/auth/session", RouteRule::Session),
    route!(GET "/connect", RouteRule::Session),
    route!(GET "/audit" => "audit_logs:read"),
    route!(GET "/config/editor" => "config:read"),
    route!(PUT "/config/draft" => "config:update"),
    route!(POST "/config/draft/validate" => "config:update"),
    route!(POST "/config/save" => "config:update"),
    route!(POST "/config/draft/download" => "config:export"),
    route!(GET "/config/history" => "config:read"),
    route!(GET "/config/history/{revision}" => "config:read"),
    route!(GET "/dashboard/summary" => "usage:read"),
    route!(GET "/dashboard/usage" => "usage:read"),
    route!(GET "/events/recent" => "request_events:list"),
    route!(GET "/events/histogram" => "request_events:list"),
    route!(GET "/events/oldest" => "request_events:list"),
    route!(GET "/events/delta" => "request_events:get"),
    route!(GET "/events/stream" => "request_events:get"),
    route!(GET "/events/detail" => "request_events:get"),
    route!(GET "/subscription-quotas/latest" => "quotas:read"),
    route!(GET "/subscription-quotas/series" => "quotas:read"),
    route!(GET "/subscription-quotas/credit-history" => "quotas:read"),
    route!(GET "/subscription-quotas/aggregate" => "quotas:read"),
    route!(GET "/subscription-quotas/pool-history" => "quotas:read"),
    route!(
        GET "/upstreams",
        RouteRule::WithProjection {
            permission: "upstreams:read",
            projection: UPSTREAM_ACCOUNT_READ,
        }
    ),
    route!(GET "/upstreams/catalog" => "upstreams:read"),
    route!(POST "/upstreams" => "upstreams:create"),
    route!(
        GET "/upstreams/{id}",
        RouteRule::WithProjection {
            permission: "upstreams:read",
            projection: UPSTREAM_ACCOUNT_READ,
        }
    ),
    route!(PUT "/upstreams/{id}" => "upstreams:update"),
    route!(PATCH "/upstreams/{id}" => "upstreams:update"),
    route!(DELETE "/upstreams/{id}" => "upstreams:delete"),
    route!(POST "/upstreams/preflight" => "upstreams:probe"),
    route!(POST "/upstreams/wif/inspect-stage1" => "upstreams:probe"),
    route!(POST "/upstreams/wif/preflight" => "upstreams:probe"),
    route!(POST "/upstreams/{id}/preflight" => "upstreams:probe_stored"),
    route!(GET "/upstreams/{id}/workspaces" => "upstreams:probe_stored"),
    route!(GET "/upstreams/{id}/usage" => "usage:read"),
    route!(GET "/upstreams/{id}/links" => "upstreams:read"),
    route!(POST "/upstreams/{id}/links" => "upstreams:update"),
    route!(DELETE "/upstreams/{id}/links/{peer_id}" => "upstreams:update"),
    route!(PUT "/upstreams/{id}/credit-grant" => "upstreams:update"),
    route!(DELETE "/upstreams/{id}/credit-grant" => "upstreams:update"),
    route!(GET "/upstreams/{id}/subscription-metadata" => "upstreams:read_account"),
    route!(POST "/upstreams/{id}/subscription-metadata/refresh" => "upstreams:probe_stored"),
    route!(GET "/upstreams/{id}/oauth/status", RouteRule::Ordinary(UPSTREAM_ACCOUNT_READ)),
    route!(PUT "/upstreams/{id}/api-key" => "upstream_credentials:update"),
    route!(PUT "/upstreams/{id}/google-credential" => "upstream_credentials:update"),
    route!(PUT "/upstreams/{id}/oauth-credential" => "upstream_credentials:update"),
    route!(PUT "/upstreams/{id}/wif-credential" => "upstream_credentials:update"),
    route!(PUT "/upstreams/{id}/destination" => "upstream_credentials:update"),
    route!(POST "/upstreams/{id}/oauth/start" => "upstream_credentials:update"),
    route!(POST "/upstreams/{id}/oauth/complete" => "upstream_credentials:update"),
    route!(POST "/oauth/draft/start" => "upstream_credentials:update"),
    route!(POST "/oauth/draft/complete" => "upstream_credentials:update"),
    route!(POST "/upstreams/from-oauth-draft" => "upstream_credentials:update"),
    route!(GET "/upstreams/{id}/warmup" => "upstreams:read"),
    route!(GET "/upstreams/{id}/warmup/attempts" => "upstreams:read"),
    route!(POST "/upstreams/{id}/warmup/fire-now" => "upstreams:warmup"),
    route!(DELETE "/upstreams/{id}/warmup-dialect-plugin" => "upstreams:update"),
    route!(GET "/upstreams/limit-resets" => "upstreams:read_account"),
    route!(GET "/upstreams/{id}/limit-resets" => "upstreams:read_account"),
    route!(GET "/upstreams/{id}/limit-resets/history" => "upstreams:read_account"),
    route!(POST "/upstreams/{id}/limit-resets/claim" => "upstreams:claim_limit_reset"),
    route!(GET "/openai/organization-credential" => "openai_org_credential:read"),
    route!(PUT "/openai/organization-credential" => "openai_org_credential:update"),
    route!(GET "/openai/organization-credentials" => "openai_org_credential:read"),
    route!(PUT "/openai/organization-credentials/{org_id}" => "openai_org_credential:update"),
    route!(DELETE "/openai/organization-credentials/{org_id}" => "openai_org_credential:update"),
    route!(GET "/principals" => "principals:read"),
    route!(POST "/principals" => "principals:create"),
    route!(GET "/principals/{id}" => "principals:read"),
    route!(PATCH "/principals/{id}" => "principals:update"),
    route!(DELETE "/principals/{id}" => "principals:delete"),
    route!(POST "/principals/{id}/enable" => "principals:update"),
    route!(POST "/principals/{id}/disable" => "principals:update"),
    route!(GET "/principals/{id}/allowed_models" => "principals:read"),
    route!(PUT "/principals/{id}/allowed_models" => "principals:update"),
    route!(GET "/principals/{id}/router-terminal" => "principals:read"),
    route!(PUT "/principals/{id}/router-terminal" => "principals:update"),
    route!(GET "/principals/{id}/keys" => "principal_keys:list"),
    route!(POST "/principals/{id}/keys" => "principal_keys:issue"),
    route!(POST "/principals/{id}/keys/{key_id}/revoke" => "principal_keys:revoke"),
    route!(GET "/principals/{principal_id}/cache-keepalive" => "cache_keepalive:read"),
    route!(PUT "/principals/{principal_id}/cache-keepalive" => "cache_keepalive:update"),
    route!(GET "/principals/{principal_id}/cache-keepalive/detail" => "cache_keepalive:read"),
    route!(GET "/federation/issuers" => "federation_issuers:read"),
    route!(POST "/federation/issuers" => "federation_issuers:write"),
    route!(GET "/federation/issuers/{id}" => "federation_issuers:read"),
    route!(PATCH "/federation/issuers/{id}" => "federation_issuers:write"),
    route!(DELETE "/federation/issuers/{id}" => "federation_issuers:write"),
    route!(GET "/federation/connect" => "federation_issuers:read"),
    route!(PUT "/federation/connect" => "federation_issuers:write"),
    route!(GET "/federation/rules" => "federation_rules:read"),
    route!(POST "/federation/rules" => "federation_rules:write"),
    route!(GET "/federation/rules/{id}" => "federation_rules:read"),
    route!(PATCH "/federation/rules/{id}" => "federation_rules:write"),
    route!(DELETE "/federation/rules/{id}" => "federation_rules:write"),
    route!(GET "/federation/identities" => "federation_identities:read"),
    route!(DELETE "/federation/identities/{id}" => "federation_identities:delete"),
    route!(GET "/federation/signing-keys" => "federation_signing_keys:read"),
    route!(POST "/federation/signing-keys/rotate" => "federation_signing_keys:rotate"),
    route!(POST "/federation/signing-keys/{kid}/retire" => "federation_signing_keys:retire"),
    route!(GET "/plugins/registry" => "plugins:read"),
    route!(GET "/plugins/registry/{id}" => "plugins:read"),
    route!(GET "/plugins/registry/{id}/references" => "plugins:read"),
    route!(PATCH "/plugins/registry/{id}" => "plugins:update"),
    route!(DELETE "/plugins/registry/{id}" => "plugins:delete"),
    route!(POST "/plugins/registry/{id}/delete-with-references" => "plugin_chains:update"),
    route!(POST "/plugins/wasm" => "plugins:upload"),
    route!(POST "/plugins/wasm/gc" => "plugins:delete"),
    route!(GET "/principals/{principal_id}/plugin-chain" => "plugin_chains:read"),
    route!(POST "/principals/{principal_id}/plugin-chain" => "plugin_chains:update"),
    route!(POST "/principals/{principal_id}/plugin-chain/reorder" => "plugin_chains:update"),
    route!(GET "/plugin-chain-entries/{id}" => "plugin_chains:read"),
    route!(DELETE "/plugin-chain-entries/{id}" => "plugin_chains:update"),
    route!(GET "/plugins/default-chains" => "plugin_chains:read"),
    route!(POST "/plugins/default-chains" => "plugin_chains:update"),
    route!(PUT "/plugins/default-chains/shape" => "plugin_chains:update"),
    route!(POST "/plugins/default-chains/reorder" => "plugin_chains:update"),
    route!(GET "/plugins/default-chain-entries/{id}" => "plugin_chains:read"),
    route!(DELETE "/plugins/default-chain-entries/{id}" => "plugin_chains:update"),
    route!(GET "/status" => "status:read"),
    route!(GET "/export" => "resources:export"),
];

const ROLE_READ: RouteRule = RouteRule::Management(&[ROLES_READ]);
const ROLE_CREATE: RouteRule = RouteRule::Management(&[ROLES_WRITE]);
const ROLE_EDIT: RouteRule = RouteRule::Management(ROLE_MUTATION);
const ASSIGNMENTS_READ: RouteRule = RouteRule::Management(&[BINDINGS_READ]);
const ASSIGNMENTS_WRITE: RouteRule = RouteRule::Management(&[BINDINGS_WRITE]);

const MANAGEMENT_ROUTES: &[Route] = &[
    route!(GET "/rbac/roles", ROLE_READ),
    route!(POST "/rbac/roles", ROLE_CREATE),
    route!(PUT "/rbac/roles/{id}", ROLE_EDIT),
    route!(DELETE "/rbac/roles/{id}", ROLE_EDIT),
    route!(GET "/rbac/roles/{id}/proposal", ROLE_READ),
    route!(POST "/rbac/roles/{id}/apply", ROLE_EDIT),
    route!(GET "/rbac/actors", ASSIGNMENTS_READ),
    route!(POST "/rbac/actors/{actor_id}/bindings", ASSIGNMENTS_WRITE),
    route!(PUT "/rbac/actors/{actor_id}/bindings/builtin", ASSIGNMENTS_WRITE),
    route!(DELETE "/rbac/actors/{actor_id}/bindings/{binding_id}", ASSIGNMENTS_WRITE),
    route!(POST "/rbac/actors/{actor_id}/disable", ASSIGNMENTS_WRITE),
    route!(POST "/rbac/actors/{actor_id}/enable", ASSIGNMENTS_WRITE),
    route!(GET "/rbac/settings", ASSIGNMENTS_READ),
    route!(PUT "/rbac/settings/default", ASSIGNMENTS_WRITE),
    route!(DELETE "/rbac/settings/default", ASSIGNMENTS_WRITE),
    route!(POST "/rbac/settings/mode", RouteRule::ModeTransition),
];

fn mapped_routes() -> impl Iterator<Item = &'static Route> {
    ORDINARY_ROUTES.iter().chain(MANAGEMENT_ROUTES)
}

pub(crate) fn rule(method: &Method, matched_path: &str) -> Option<RouteRule> {
    let method = if method == Method::HEAD {
        "GET"
    } else {
        method.as_str()
    };
    mapped_routes()
        .find_map(|&(verb, path, rule)| (method == verb && matched_path == path).then_some(rule))
}

/// Retains the actual path and method registrations for the coverage test.
pub(crate) struct ProtectedRouter {
    router: Router<AdminState>,
    #[cfg(test)]
    paths: std::collections::BTreeSet<&'static str>,
    #[cfg(test)]
    probe: Router<AdminState>,
}

impl ProtectedRouter {
    pub(crate) fn new() -> Self {
        Self {
            router: Router::new(),
            #[cfg(test)]
            paths: Default::default(),
            #[cfg(test)]
            probe: Router::new(),
        }
    }

    pub(crate) fn route(
        mut self,
        path: &'static str,
        method_router: MethodRouter<AdminState>,
    ) -> Self {
        #[cfg(test)]
        {
            self.paths.insert(path);
            // Layer the MethodRouter rather than the entire path; the probe
            // must not observe Axum's implicit method-not-allowed fallback.
            let probe = method_router
                .clone()
                .route_layer(axum::middleware::from_fn(tests::observe_endpoint));
            self.probe = self.probe.route(path, probe);
        }
        self.router = self.router.route(path, method_router);
        self
    }

    pub(crate) fn merge(mut self, other: Self) -> Self {
        self.router = self.router.merge(other.router);
        #[cfg(test)]
        {
            self.paths.extend(other.paths);
            self.probe = self.probe.merge(other.probe);
        }
        self
    }

    pub(crate) fn into_router(self) -> Router<AdminState> {
        self.router
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use axum::{
        body::Body,
        extract::{MatchedPath, Request},
        http::StatusCode,
        middleware,
    };
    use tower::ServiceExt;

    use super::*;
    use crate::rbac::catalog::CATALOG;

    pub(super) async fn observe_endpoint(
        path: MatchedPath,
        _: Request,
        _: middleware::Next,
    ) -> impl axum::response::IntoResponse {
        (
            StatusCode::NO_CONTENT,
            [("x-matched-admin-path", path.as_str().to_owned())],
        )
    }

    #[tokio::test]
    async fn every_authenticated_route_has_exactly_one_current_mapping() {
        let protected = crate::routes::protected_routes();
        let router = protected
            .probe
            .with_state(crate::routes::tests::test_state_without_storage());
        let methods = [
            Method::GET,
            Method::HEAD,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
            Method::CONNECT,
            Method::TRACE,
        ];
        let mut registered = BTreeSet::new();
        for path in protected.paths {
            let concrete: String = path
                .split('/')
                .map(|segment| {
                    if segment.starts_with('{') {
                        "route-coverage-id"
                    } else {
                        segment
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            for method in &methods {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(&concrete)
                            .method(method.clone())
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                if response
                    .headers()
                    .get("x-matched-admin-path")
                    .is_some_and(|matched| matched == path)
                {
                    assert!(rule(method, path).is_some(), "unmapped {method} {path}");
                    if method != Method::HEAD {
                        registered.insert((method.as_str(), path));
                    }
                }
            }
        }
        let mapped: BTreeSet<_> = mapped_routes()
            .map(|&(method, path, rule)| {
                match rule {
                    RouteRule::Ordinary(name) => assert!(
                        CATALOG.permission(name).is_some(),
                        "unknown permission for {method} {path}"
                    ),
                    RouteRule::WithProjection {
                        permission,
                        projection,
                    } => assert!(
                        [permission, projection]
                            .into_iter()
                            .all(|name| CATALOG.permission(name).is_some())
                    ),
                    RouteRule::Management(names) => {
                        assert!(names.iter().all(|name| CATALOG.permission(name).is_some()))
                    }
                    RouteRule::Session => assert!(matches!(
                        (method, path),
                        ("GET", "/admin/v1/auth/session" | "/admin/v1/connect")
                    )),
                    RouteRule::ModeTransition => {
                        assert!(
                            MANAGER
                                .iter()
                                .all(|name| CATALOG.permission(name).is_some())
                        );
                    }
                }
                (method, path)
            })
            .collect();
        assert_eq!(
            mapped.len(),
            mapped_routes().count(),
            "duplicate route mappings"
        );
        assert_eq!(registered, mapped);
    }
}
