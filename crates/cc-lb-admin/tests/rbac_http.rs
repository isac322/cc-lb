use axum::http::{HeaderMap, StatusCode, header};
use cc_lb_admin::rbac::{CATALOG_EPOCH, reconcile_startup};
use cc_lb_config::Config;
use cc_lb_storage_api::{
    RBAC_BUILTIN_ADMIN_ID as ADMIN, RBAC_BUILTIN_VIEWER_ID as VIEWER, RbacMode,
    RbacPendingProposal, RbacStore, RbacWriteOp, RbacWritePlan,
};
use serde_json::{Value, json};

use crate::{
    admin_test_common::{SpawnedAdminServer, spawn_admin_server},
    cloudflare_access_auth::{ACCESS_AUDIENCE, ACCESS_HEADER, JwtFixture, unix_secs},
    config_admin_common::{app, authed_json, test_state},
};

const SESSION: &str = "/admin/v1/auth/session";
const ROLES: &str = "/admin/v1/rbac/roles";
const ACTORS: &str = "/admin/v1/rbac/actors";
const SETTINGS: &str = "/admin/v1/rbac/settings";
const MODE: &str = "/admin/v1/rbac/settings/mode";
const DEFAULT: &str = "/admin/v1/rbac/settings/default";
const MANAGER: [&str; 3] = [
    "admin_roles:write",
    "admin_role_bindings:write",
    "admin_roles:escalate",
];

struct RbacTest {
    jwt: JwtFixture,
    server: SpawnedAdminServer,
}

impl RbacTest {
    async fn new() -> Self {
        let jwt = JwtFixture::new().await;
        let server = jwt.server(true).await;
        Self { jwt, server }
    }

    fn human(&self, subject: &str) -> String {
        self.jwt.token(
            subject,
            Some("same-email@example.com"),
            None,
            json!(ACCESS_AUDIENCE),
            unix_secs() + 300,
        )
    }

    fn service(&self, subject: &str) -> String {
        self.jwt.token(
            "",
            None,
            Some(subject),
            json!(ACCESS_AUDIENCE),
            unix_secs() + 300,
        )
    }

    async fn request(
        &self,
        token: Option<&str>,
        method: &str,
        path: &str,
        etag: Option<u64>,
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut headers = Vec::new();
        let if_match = etag.map(|etag| format!("W/\"{etag}\""));
        if let Some(if_match) = if_match.as_deref() {
            headers.push(("if-match", if_match));
        }
        if let Some(token) = token {
            headers.push((ACCESS_HEADER, token));
            self.server
                .client
                .json_without_bearer(method, path, body, &headers)
                .await
        } else {
            self.server.client.json(method, path, body, &headers).await
        }
    }

    async fn session(&self, token: Option<&str>) -> Value {
        let (status, headers, value) = self.request(token, "GET", SESSION, None, None).await;
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(!headers.contains_key(header::ETAG));
        value
    }

    async fn create(&self, caller: Option<&str>, key: &str, permissions: &[&str]) -> Value {
        let (status, headers, value) = self
            .request(
                caller,
                "POST",
                ROLES,
                None,
                Some(json!({"key": key, "name": key, "permissions": permissions})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
        assert_eq!(headers[header::ETAG], format!("W/\"{}\"", value["etag"]));
        value
    }

    async fn role(&self, id: &str) -> Value {
        let (status, _, value) = self.request(None, "GET", ROLES, None, None).await;
        assert_eq!(status, StatusCode::OK);
        value["roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|role| role["id"] == id)
            .unwrap()
            .clone()
    }

    async fn assign(&self, actor: &Value, role: &Value, replace: bool) -> Value {
        let path = format!(
            "{ACTORS}/{}/bindings{}",
            text(actor, "actor_id"),
            if replace { "/builtin" } else { "" }
        );
        let (status, _, value) = self
            .request(
                None,
                if replace { "PUT" } else { "POST" },
                &path,
                Some(num(actor, "actor_etag")),
                Some(json!({"role_id": role["id"], "role_etag": role["etag"]})),
            )
            .await;
        assert_eq!(
            status,
            if replace {
                StatusCode::OK
            } else {
                StatusCode::CREATED
            },
            "{value}"
        );
        value
    }

    async fn manager(&self) -> String {
        let token = self.human("manager");
        let actor = self.session(Some(&token)).await;
        self.assign(&actor, &self.role(ADMIN).await, has(&actor, "usage:read"))
            .await;
        token
    }

    async fn transition(
        &self,
        token: Option<&str>,
        from: &str,
        to: &str,
        etag: Option<u64>,
    ) -> (StatusCode, Value) {
        let (status, _, value) = self
            .request(
                token,
                "POST",
                MODE,
                etag,
                Some(json!({"from": from, "to": to})),
            )
            .await;
        (status, value)
    }

    async fn advance(&self, token: &str, from: &str, to: &str) {
        let etag = num(&self.session(Some(token)).await, "settings_etag");
        let (status, body) = self.transition(Some(token), from, to, Some(etag)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["mode"], to);
    }

    async fn enter_enforce(&self, token: &str) {
        self.advance(token, "off", "shadow").await;
        self.advance(token, "shadow", "enforce").await;
    }

    async fn set_viewer_default(&self) {
        let viewer = self.role(VIEWER).await;
        let etag = num(&self.session(None).await, "settings_etag");
        let (status, _, body) = self
            .request(
                None,
                "PUT",
                DEFAULT,
                Some(etag),
                Some(json!({"role_id": VIEWER, "role_etag": viewer["etag"]})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap()
}
fn num(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap()
}
fn has(value: &Value, permission: &str) -> bool {
    value["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| name == permission)
}

#[tokio::test]
async fn connect_answers_every_role_with_only_what_it_offers() {
    const CONNECT: &str = "/admin/v1/connect";
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let auditor = fixture.human("auditor");
    let role = fixture
        .create(None, "audit-only", &["audit_logs:read"])
        .await;
    fixture
        .assign(&fixture.session(Some(&auditor)).await, &role, false)
        .await;
    let viewer = fixture.human("viewer");
    fixture
        .assign(
            &fixture.session(Some(&viewer)).await,
            &fixture.role(VIEWER).await,
            false,
        )
        .await;

    for (id, enabled) in [("open", true), ("off", false), ("hidden", true)] {
        let (status, _, body) = fixture
            .request(
                None,
                "POST",
                "/admin/v1/federation/issuers",
                None,
                Some(json!({
                    "id": id,
                    "name": format!("{id}-name"),
                    "issuer_url": format!("https://{id}.example.com"),
                    "inline_jwks": "{\"keys\":[]}",
                    "proxy_header": format!("x-{id}-jwt"),
                    "fallback_subject_claim": "common_name",
                    "audiences": ["cc-lb"],
                    "enabled": enabled
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    for (id, issuer, enabled) in [
        ("open-rule", "open", true),
        ("open-rule-off", "open", false),
        ("off-rule", "off", true),
        ("hidden-rule", "hidden", true),
    ] {
        let (status, _, body) = fixture
            .request(
                None,
                "POST",
                "/admin/v1/federation/rules",
                None,
                Some(json!({
                    "id": id,
                    "issuer_id": issuer,
                    "name": format!("{id}-name"),
                    "match_claims": { "email_domain": "example.com" },
                    "mapping_mode": "jit_human",
                    "jit_template": { "name_prefix": "fed-" },
                    "token_ttl_secs": 600,
                    "enabled": enabled
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
    }
    let (status, _, body) = fixture
        .request(
            None,
            "PUT",
            "/admin/v1/federation/connect",
            Some(0),
            Some(json!({ "default_issuer_id": "open", "hidden_issuer_ids": ["hidden"] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    fixture.enter_enforce(&manager).await;

    for denied in [
        "/admin/v1/status",
        "/admin/v1/principals",
        "/admin/v1/federation/issuers",
        "/admin/v1/federation/rules",
        "/admin/v1/federation/connect",
    ] {
        let (status, _, _) = fixture
            .request(Some(&auditor), "GET", denied, None, None)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    }
    let mut expected = json!({
        "proxy_keys_disabled": false,
        "federation_enabled": true,
        "has_principals": false,
        "default_issuer_id": "open",
        "issuers": [{
            "id": "open",
            "name": "open-name",
            "issuer_url": "https://open.example.com",
            "proxy_header": "x-open-jwt",
            "audiences": ["cc-lb"]
        }],
        "rules": [{
            "id": "open-rule",
            "issuer_id": "open",
            "name": "open-rule-name",
            "mapping_mode": "jit_human",
            "token_ttl_secs": 600
        }]
    });
    for reader in [Some(auditor.as_str()), Some(viewer.as_str()), None] {
        let (status, _, body) = fixture.request(reader, "GET", CONNECT, None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, expected);
    }
    let (status, _, _) = fixture.server.client.get_without_auth(CONNECT).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _, body) = fixture
        .request(
            None,
            "POST",
            "/admin/v1/principals",
            None,
            Some(json!({
                "name": "first",
                "kind": "machine",
                "allowed_models": [],
                "default_limits": []
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    // The default is not named once it is switched off.
    let (status, _, body) = fixture
        .request(
            None,
            "PATCH",
            "/admin/v1/federation/issuers/open",
            Some(0),
            Some(json!({ "enabled": false })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    expected["has_principals"] = json!(true);
    expected["default_issuer_id"] = json!(null);
    expected["issuers"] = json!([]);
    expected["rules"] = json!([]);
    let (_, _, body) = fixture
        .request(Some(&auditor), "GET", CONNECT, None, None)
        .await;
    assert_eq!(body, expected);
}

#[tokio::test]
async fn anthropic_wif_principal_names_require_account_access() {
    use cc_lb_storage_api::{
        ApiKeyOrgCapability, ApiKeyUsagePollOutcome, UpstreamApiKeyStore, UpstreamKind,
        UpstreamStore, UpstreamWifCreate, WifPrincipal, WifPrincipalIdentity,
    };
    use uuid::Uuid;

    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let reader = fixture.human("wif-inventory-reader");
    let actor = fixture.session(Some(&reader)).await;
    let read_only = fixture
        .create(None, "wif-inventory-only", &["upstreams:read"])
        .await;
    fixture.assign(&actor, &read_only, false).await;
    let upstream = fixture
        .server
        .storage
        .create_wif(UpstreamWifCreate {
            id: Uuid::new_v4(),
            kind: UpstreamKind::AnthropicApiKey,
            name: "wif-rbac-fixture".to_owned(),
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: cc_lb_domain::WifConfig::inline(
                cc_lb_domain::WifSubjectSource::File {
                    path: "/var/run/secrets/synthetic".to_owned(),
                },
                cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
                    federation_rule_id: "fdrl_Test".to_owned(),
                    organization_id: "org_test".to_owned(),
                    service_account_id: "svac_Test".to_owned(),
                    workspace_id: Some("wrkspc_Test".to_owned()),
                    expected_audience: "https://api.anthropic.com".to_owned(),
                },
            ),
        })
        .await
        .unwrap();
    let now = unix_secs();
    let identity = |id: &str, name: &str| {
        Some(WifPrincipalIdentity {
            id: id.to_owned(),
            name: name.to_owned(),
            organization_role: None,
        })
    };
    fixture
        .server
        .storage
        .write_api_key_usage_poll_outcome(
            upstream.id,
            upstream.revision,
            &ApiKeyUsagePollOutcome {
                attempted_at_unix_secs: now,
                usage_report_state: Some(ApiKeyOrgCapability::Ok),
                provider: None,
                provider_report_state: None,
                provider_report_status_metadata: None,
                wif_principal: Some(WifPrincipal {
                    scopes: vec!["org:admin".to_owned()],
                    service_account: identity("svac_Test", "Protected service account"),
                    organization: identity("org_test", "Protected organization"),
                    workspace: identity("wrkspc_Test", "Default"),
                    checked_at_unix_secs: now,
                }),
                access_revision_seen: 0,
                consecutive_failures: 0,
                next_poll_after_unix_secs: None,
                last_success_at_unix_secs: Some(now),
                legacy_key_hint: None,
                claim_token: None,
                buckets: Vec::new(),
            },
        )
        .await
        .unwrap();
    fixture.enter_enforce(&manager).await;
    let detail = format!("/admin/v1/upstreams/{}", upstream.id);
    for endpoint in [detail.as_str(), "/admin/v1/upstreams"] {
        for (auth, can_read_account) in [(Some(reader.as_str()), false), (None, true)] {
            let (status, _, body) = fixture.request(auth, "GET", endpoint, None, None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let row = if endpoint == detail {
                &body
            } else {
                body["upstreams"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|row| row["id"] == upstream.id.to_string())
                    .unwrap()
            };
            let principal = &row["wif_principal"];
            assert_eq!(principal["scopes"], json!(["org:admin"]));
            assert_eq!(principal["workspace"]["name"], "Default");
            if can_read_account {
                assert_eq!(
                    principal["service_account"]["name"],
                    "Protected service account"
                );
                assert_eq!(principal["organization"]["name"], "Protected organization");
            } else {
                assert!(principal.get("service_account").is_none());
                assert!(principal.get("organization").is_none());
            }
        }
    }
}

#[tokio::test]
async fn oauth_inventory_projection_matches_detail_and_tracks_account_permission() {
    use cc_lb_aead::{AeadEncryptedField, AeadService, OAuthTokenBundle};
    use cc_lb_storage_api::{
        OrganizationMetadataRecord, OrganizationMetadataStore, UpstreamStore,
        UpstreamSubscriptionMetadataRecord, UpstreamSubscriptionMetadataStore,
    };
    use uuid::Uuid;

    const INVENTORY: &str = "/admin/v1/upstreams";
    let claude_plan = json!({
        "organization_metadata": {
            "organization_type": "claude_max",
            "rate_limit_tier": "default_claude_max_20x",
        },
    });
    const FIELDS: [&str; 7] = [
        "status",
        "has_credentials",
        "expires_at_unix_secs",
        "refresh_token_present",
        "refresh_token_expires_at_unix_secs",
        "mode",
        "can_refresh",
    ];
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let reader = fixture.human("inventory-reader");
    let actor = fixture.session(Some(&reader)).await;
    let inventory_role = fixture
        .create(None, "inventory-only", &["upstreams:read"])
        .await;
    let account_role = fixture
        .create(None, "account-only", &["upstreams:read_account"])
        .await;
    fixture.assign(&actor, &inventory_role, false).await;
    let account_reader = fixture.human("account-reader");
    fixture
        .assign(
            &fixture.session(Some(&account_reader)).await,
            &account_role,
            false,
        )
        .await;
    let probe_role = fixture
        .create(None, "probe-only", &["upstreams:probe_stored"])
        .await;
    let prober = fixture.human("metadata-prober");
    fixture
        .assign(&fixture.session(Some(&prober)).await, &probe_role, false)
        .await;
    let mut rows = Vec::new();
    let now = unix_secs();
    let aead = AeadService::from_master_key([0; 32]);
    for (name, kind, expected) in [
        ("yearly", "anthropic_oauth", "active"),
        ("expired", "openai_oauth", "expired"),
        ("corrupted", "gemini_oauth", "corrupted"),
        ("missing", "xai_oauth", "missing"),
        ("wrong-kind", "openai_api_key", "wrong_kind"),
    ] {
        let (status, _, row) = fixture
            .request(
                None,
                "POST",
                INVENTORY,
                None,
                Some(json!({"kind": kind, "name": name})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{row}");
        let id = Uuid::parse_str(text(&row, "id")).expect("valid upstream ID");
        let (status, _, row) = fixture
            .request(
                None,
                "PATCH",
                &format!("{INVENTORY}/{id}"),
                Some(num(&row, "spec_revision")),
                Some(json!({"enabled": false})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{row}");
        if matches!(expected, "active" | "expired" | "corrupted") {
            let never_refresh = expected == "active";
            let aad = if expected == "corrupted" {
                Uuid::nil()
            } else {
                id
            };
            let tokens = AeadEncryptedField::encrypt(
                &aead,
                &OAuthTokenBundle {
                    access_token: "fixture-access".to_owned(),
                    refresh_token: "fixture-refresh".to_owned(),
                    expires_at_unix_secs: if never_refresh {
                        now + 2_000_000
                    } else {
                        now - 10
                    },
                    refresh_token_expires_at_unix_secs: Some(now + 2_000),
                    account_id: Some("fixture-identity".to_owned()),
                    scopes: vec!["fixture-scope".to_owned()],
                    never_refresh,
                    issued_at_unix_secs: None,
                    project_id: None,
                    oauth_profile: Default::default(),
                    muse: None,
                },
                aad.as_bytes(),
            )
            .expect("seal fixture credential");
            fixture
                .server
                .storage
                .store_oauth_tokens(id, num(&row, "spec_revision"), tokens, never_refresh)
                .await
                .expect("store fixture credential");
        }
        if expected == "active" {
            fixture
                .server
                .storage
                .put_upstream_subscription_metadata(&UpstreamSubscriptionMetadataRecord {
                    upstream_id: id,
                    organization_uuid: Some("synthetic-organization".to_owned()),
                    organization_role: Some("synthetic-role".to_owned()),
                    workspace_role: None,
                    observed_at_unix_millis: 42,
                    last_error: None,
                    raw_roles: Some("synthetic-roles".to_owned()),
                    account_email: Some("member@example.test".to_owned()),
                    raw_bootstrap: None,
                })
                .await
                .unwrap();
            fixture
                .server
                .storage
                .put_organization_metadata(&OrganizationMetadataRecord {
                    organization_uuid: "synthetic-organization".to_owned(),
                    organization_type: Some("claude_max".to_owned()),
                    rate_limit_tier: Some("default_claude_max_20x".to_owned()),
                    organization_name: Some("Synthetic Organization".to_owned()),
                    seat_tier: None,
                    has_extra_usage_enabled: None,
                    billing_type: None,
                    subscription_created_at_unix_secs: None,
                    account_email: Some("member@example.test".to_owned()),
                    account_display_name: None,
                    account_uuid: None,
                    overage_credit_amount_minor_units: None,
                    overage_credit_currency: None,
                    overage_credit_granted: None,
                    overage_credit_eligible: None,
                    observed_at_unix_millis: 42,
                    last_error: None,
                    raw_profile: Some("synthetic-profile".to_owned()),
                    raw_overage_grant: None,
                })
                .await
                .unwrap();
        }
        rows.push((id, expected));
    }

    // In off and shadow modes the ordinary detail read is also allowed.
    for mode in ["off", "shadow"] {
        if mode == "shadow" {
            fixture.advance(&manager, "off", "shadow").await;
        }
        let (status, _, body) = fixture
            .request(Some(&reader), "GET", INVENTORY, None, None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["upstreams"].as_array().expect("inventory").len(),
            rows.len()
        );
        assert!(
            body["upstreams"]
                .as_array()
                .expect("inventory")
                .iter()
                .any(|row| {
                    row["name"] == "yearly"
                        && row["oauth_reconnect"]["mode"] == "long_lived_365d"
                        && row["subscription_plan"] == claude_plan
                })
        );
    }
    fixture.advance(&manager, "shadow", "enforce").await;

    let (status, _, denied) = fixture
        .request(Some(&reader), "GET", INVENTORY, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        denied["upstreams"]
            .as_array()
            .expect("inventory")
            .iter()
            .all(|row| {
                row.get("oauth_reconnect").is_none()
                    && row.get("subscription_plan").is_none()
                    && row.get("account_email").is_none()
            })
    );
    let yearly_uri = format!("{INVENTORY}/{}", rows.first().expect("yearly case").0);
    let oauth_uri = format!("{yearly_uri}/oauth/status");
    let metadata_uri = format!("{yearly_uri}/subscription-metadata");
    for (token, expected) in [
        (&reader, StatusCode::FORBIDDEN),
        (&account_reader, StatusCode::OK),
        (&prober, StatusCode::FORBIDDEN),
    ] {
        let (status, _, body) = fixture
            .request(Some(token), "GET", &metadata_uri, None, None)
            .await;
        assert_eq!(status, expected);
        if status == StatusCode::OK {
            assert_eq!(
                body["organization_metadata"]["account_email"],
                "member@example.test"
            );
            assert_eq!(
                body["subscription_metadata"]["raw_roles"],
                "synthetic-roles"
            );
        }
    }
    // The valid-but-missing ID exercises refresh admission without provider I/O.
    let refresh_uri = format!("{INVENTORY}/{}/subscription-metadata/refresh", Uuid::nil());
    for (token, expected) in [
        (&account_reader, StatusCode::FORBIDDEN),
        (&prober, StatusCode::NOT_FOUND),
    ] {
        let (status, _, _) = fixture
            .request(Some(token), "POST", &refresh_uri, None, None)
            .await;
        assert_eq!(status, expected);
    }
    let (status, _, detail) = fixture
        .request(Some(&reader), "GET", &yearly_uri, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(detail.get("oauth_reconnect").is_none());
    let (status, _, _) = fixture
        .request(Some(&reader), "GET", &oauth_uri, None, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = fixture
        .request(Some(&account_reader), "GET", INVENTORY, None, None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = fixture
        .request(Some(&account_reader), "GET", &oauth_uri, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, _) = fixture
        .server
        .client
        .json_without_bearer("GET", INVENTORY, None, &[])
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    fixture
        .assign(&fixture.session(Some(&reader)).await, &account_role, false)
        .await;
    let (status, headers, allowed) = fixture
        .request(Some(&reader), "GET", INVENTORY, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let (status, _, detail) = fixture
        .request(Some(&reader), "GET", &yearly_uri, None, None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(detail.get("oauth_reconnect").is_none());
    let (status, headers, filtered) = fixture
        .request(
            Some(&reader),
            "GET",
            &format!("{INVENTORY}?providers=anthropic&limit=1"),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["X-Total-Count"], "1");
    assert_eq!(filtered["upstreams"][0]["subscription_plan"], claude_plan);
    let (status, _, page) = fixture
        .request(
            Some(&reader),
            "GET",
            &format!("{INVENTORY}?providers=anthropic&after={}", rows[0].0),
            None,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["upstreams"], json!([]));

    let result = allowed["upstreams"].as_array().expect("inventory");
    for (id, expected) in rows {
        let id = id.to_string();
        let row = result
            .iter()
            .find(|row| row["id"] == id)
            .expect("seeded row");
        assert_eq!(row["enabled"], false);
        let (status, _, detail) = fixture
            .request(
                Some(&reader),
                "GET",
                &format!("{INVENTORY}/{id}/oauth/status"),
                None,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["status"], expected);
        assert_eq!(
            row.get("account_email"),
            (expected == "active")
                .then(|| json!("member@example.test"))
                .as_ref(),
        );
        if expected == "wrong_kind" {
            assert!(row.get("oauth_reconnect").is_none());
            assert!(row.get("subscription_plan").is_none());
            continue;
        }
        assert_eq!(
            row.get("subscription_plan"),
            Some(if expected == "active" {
                &claude_plan
            } else {
                &Value::Null
            }),
        );
        let projection = row["oauth_reconnect"]
            .as_object()
            .expect("inventory OAuth projection");
        assert_eq!(projection.len(), FIELDS.len());
        for key in FIELDS {
            assert_eq!(projection.get(key), detail.get(key), "{id}: {key}");
        }
        if expected == "active" {
            assert!(projection["refresh_token_expires_at_unix_secs"].is_null());
            assert_eq!(projection["can_refresh"], false);
        }
    }
}

#[tokio::test]
async fn oauth_import_requires_the_credential_grant_in_enforce() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let spec_writer = fixture.human("spec-writer");
    let credential_writer = fixture.human("credential-writer");
    let spec_role = fixture
        .create(
            None,
            "upstream-spec",
            &["upstreams:create", "upstreams:update"],
        )
        .await;
    let credential_role = fixture
        .create(
            None,
            "upstream-credential",
            &["upstream_credentials:update"],
        )
        .await;
    fixture
        .assign(
            &fixture.session(Some(&spec_writer)).await,
            &spec_role,
            false,
        )
        .await;
    fixture
        .assign(
            &fixture.session(Some(&credential_writer)).await,
            &credential_role,
            false,
        )
        .await;
    fixture.enter_enforce(&manager).await;

    let (status, _, shell) = fixture
        .request(
            Some(&spec_writer),
            "POST",
            "/admin/v1/upstreams",
            None,
            Some(json!({"kind": "openai_oauth", "name": "delegated-import"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    let uri = format!("/admin/v1/upstreams/{}", text(&shell, "id"));
    let revision = Some(num(&shell, "spec_revision"));
    let provider = MockServer::start().await;
    let mut body = json!({
        "oauth_tokens": {
            "access_token": "fixture-oauth-access",
            "expires_at_unix_secs": 4_000_000_000u64,
            "never_refresh": true,
        }
    });
    let (status, _, error) = fixture
        .request(
            Some(&spec_writer),
            "PATCH",
            &uri,
            revision,
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    let route = format!("{uri}/oauth-credential");
    body["base_url"] = json!(provider.uri());
    let (status, _, error) = fixture
        .request(
            Some(&spec_writer),
            "PUT",
            &route,
            revision,
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{error}");
    assert!(provider.received_requests().await.unwrap().is_empty());

    Mock::given(method("GET"))
        .and(path("/models"))
        .and(header("authorization", "Bearer fixture-oauth-access"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&provider)
        .await;
    let (status, _, _) = fixture
        .request(
            Some(&credential_writer),
            "PUT",
            &route,
            revision,
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    let (status, _, unchanged) = fixture.request(None, "GET", &uri, None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(unchanged["base_url"].is_null());
    assert_eq!(unchanged["spec_revision"], shell["spec_revision"]);
    let (_, _, oauth_status) = fixture
        .request(None, "GET", &format!("{uri}/oauth/status"), None, None)
        .await;
    assert_eq!(oauth_status["has_credentials"], false);

    let next = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/codex/models"))
        .and(header("authorization", "Bearer fixture-oauth-access"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"models": []})))
        .expect(1)
        .mount(&next)
        .await;
    let custom = format!("{}/codex", next.uri());
    body["base_url"] = json!(custom);
    let (status, _, imported) = fixture
        .request(
            Some(&credential_writer),
            "PUT",
            &route,
            revision,
            Some(body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(imported["id"], shell["id"]);
    assert_eq!(imported["base_url"], custom);
}

#[tokio::test]
async fn only_credential_writers_can_change_the_upstream_destination_in_enforce() {
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path},
    };

    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let spec_writer = fixture.human("destination-spec-writer");
    let credential_writer = fixture.human("destination-credential-writer");
    for (token, role, permissions) in [
        (
            &spec_writer,
            "destination-spec",
            &["upstreams:create", "upstreams:update"][..],
        ),
        (
            &credential_writer,
            "destination-credential",
            &["upstream_credentials:update"][..],
        ),
    ] {
        let role = fixture.create(None, role, permissions).await;
        fixture
            .assign(&fixture.session(Some(token)).await, &role, false)
            .await;
    }
    fixture.enter_enforce(&manager).await;

    let next = MockServer::start().await;
    let original = MockServer::start().await;
    let (status, _, denied) = fixture
        .request(
            Some(&spec_writer),
            "POST",
            "/admin/v1/upstreams",
            None,
            Some(json!({
                "name": "destination-shell",
                "kind": "anthropic_api_key",
                "base_url": next.uri(),
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{denied}");
    assert_eq!(denied["field"], "base_url");
    assert!(text(&denied, "reason").contains("/destination"));
    // The grant is checked before the body, so the answer does not name the field.
    let misspelled = json!({"name": "misspelled", "kind": "anthropic_api_key", "enabld": false});
    for (caller, expected) in [
        (&credential_writer, StatusCode::FORBIDDEN),
        (&spec_writer, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (status, _, refused) = fixture
            .request(
                Some(caller),
                "POST",
                "/admin/v1/upstreams",
                None,
                Some(misspelled.clone()),
            )
            .await;
        assert_eq!(status, expected, "{refused}");
        assert_eq!(
            refused.to_string().contains("enabld"),
            expected == StatusCode::UNPROCESSABLE_ENTITY,
            "{refused}"
        );
    }

    let (status, _, shell) = fixture
        .request(
            Some(&spec_writer),
            "POST",
            "/admin/v1/upstreams",
            None,
            Some(json!({"name": "destination-shell", "kind": "anthropic_api_key"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{shell}");
    assert!(shell["base_url"].is_null());
    let uri = format!("/admin/v1/upstreams/{}", text(&shell, "id"));
    let (status, _, installed) = fixture
        .request(
            Some(&credential_writer),
            "PUT",
            &format!("{uri}/api-key"),
            Some(num(&shell, "spec_revision")),
            Some(json!({
                "api_key_value": "sk-ant-api03-qa-destination-fixture",
                "base_url": original.uri(),
                "skip_preflight": true,
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    let revision = num(&installed, "spec_revision");
    let destination = format!("{uri}/destination");
    let set_base = json!({"base_url": next.uri()});
    for (verb, body, field) in [
        ("PUT", set_base.clone(), "base_url"),
        ("PATCH", set_base.clone(), "base_url"),
        ("PATCH", json!({"base_url": null}), "base_url"),
        ("PATCH", json!({"clear_base_url": true}), "clear_base_url"),
    ] {
        let (status, _, denied) = fixture
            .request(Some(&spec_writer), verb, &uri, Some(revision), Some(body))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{denied}");
        assert_eq!(denied["field"], field);
        assert!(text(&denied, "reason").contains("/destination"));
    }
    let (status, _, _) = fixture
        .request(
            Some(&spec_writer),
            "PUT",
            &destination,
            Some(revision),
            Some(set_base.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(next.received_requests().await.unwrap().is_empty());

    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("x-api-key", "sk-ant-api03-qa-destination-fixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"id": "claude-destination-test"}]
        })))
        .expect(1)
        .mount(&next)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages/count_tokens"))
        .and(header("x-api-key", "sk-ant-api03-qa-destination-fixture"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"input_tokens": 1})))
        .expect(1)
        .mount(&next)
        .await;
    let (status, headers, updated) = fixture
        .request(
            Some(&credential_writer),
            "PUT",
            &destination,
            Some(revision),
            Some(set_base),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["base_url"], format!("{}/", next.uri()));
    assert_eq!(updated["spec_revision"], revision + 1);
    assert_eq!(updated["api_key_access"]["verified"], true);
    assert_eq!(headers[header::ETAG], format!("W/\"{}\"", revision + 1));
    assert!(original.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn m_off_head_edge_modes_do_not_weaken_control_plane_or_route_map() {
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    fixture.set_viewer_default().await;
    let viewer = fixture.human("viewer");
    let viewer_session = fixture.session(Some(&viewer)).await;
    let actor_path = format!("{ACTORS}/{}/bindings", text(&viewer_session, "actor_id"));
    for (from, mode) in [
        (None, "off"),
        (Some("off"), "shadow"),
        (Some("shadow"), "enforce"),
    ] {
        if let Some(from) = from {
            fixture.advance(&manager, from, mode).await;
        }
        for (method, path, expected) in [
            ("GET", "/admin/v1/status", StatusCode::OK),
            ("HEAD", "/admin/v1/status", StatusCode::OK),
            ("GET", "/admin/v1/upstreams", StatusCode::OK),
            (
                "HEAD",
                "/admin/v1/config/editor",
                if mode == "enforce" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::OK
                },
            ),
            (
                "GET",
                "/admin/v1/config/history/1",
                if mode == "enforce" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::NOT_FOUND
                },
            ),
            (
                "GET",
                "/admin/v1/audit?principal_id=another",
                if mode == "enforce" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::OK
                },
            ),
            ("GET", ROLES, StatusCode::FORBIDDEN),
        ] {
            assert_eq!(
                fixture
                    .request(Some(&viewer), method, path, None, None)
                    .await
                    .0,
                expected,
                "{mode} {method} {path}"
            );
        }
        let unenrolled = fixture.human("never-seen");
        for caller in [None, Some(&viewer), Some(&unenrolled)] {
            for (method, path) in [
                ("GET", "/admin/v1"),
                ("GET", "/admin/v1/"),
                ("GET", "/admin/v1/not-a-route"),
                ("POST", "/admin/v1/not-a-route/nested"),
                ("OPTIONS", "/admin/v1/not-a-route"),
            ] {
                let (status, _, body) = fixture
                    .request(caller.map(String::as_str), method, path, None, None)
                    .await;
                assert_eq!(status, StatusCode::NOT_FOUND, "{mode} {method} {path}");
                assert_eq!(body, Value::Null, "{mode} {method} {path}");
            }
            for method in ["OPTIONS", "DELETE"] {
                let (status, headers, body) = fixture
                    .request(
                        caller.map(String::as_str),
                        method,
                        "/admin/v1/status",
                        None,
                        None,
                    )
                    .await;
                assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{mode} {method}");
                assert_eq!(headers[header::ALLOW], "GET,HEAD", "{mode} {method}");
                assert_eq!(body, Value::Null, "{mode} {method}");
            }
        }
        for (method, path) in [
            ("GET", "/admin/v1/not-a-route"),
            ("OPTIONS", "/admin/v1/status"),
        ] {
            for headers in [&[][..], &[(ACCESS_HEADER, "not-a-token")][..]] {
                assert_eq!(
                    fixture
                        .server
                        .client
                        .json_without_bearer(method, path, None, headers)
                        .await
                        .0,
                    StatusCode::UNAUTHORIZED,
                    "{mode} {method} {path}"
                );
            }
        }
        assert_eq!(
            fixture
                .request(
                    Some(&viewer),
                    "POST",
                    ROLES,
                    None,
                    Some(json!({"key":"attack","name":"attack","permissions":[MANAGER[2]]}))
                )
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            fixture
                .request(
                    Some(&viewer),
                    "POST",
                    &actor_path,
                    Some(num(&viewer_session, "actor_etag")),
                    Some(json!({"role_id":ADMIN,"role_etag":0}))
                )
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let snapshot = fixture.server.storage.rbac_snapshot().await.unwrap();
    assert_eq!(snapshot.roles.len(), 2);
    assert_eq!(snapshot.bindings.len(), 2);
    assert_eq!(
        fixture
            .server
            .client
            .get_without_auth("/admin/health")
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn m_mode_and_last_manager_require_live_human_or_break_glass() {
    let fixture = RbacTest::new().await;
    let off = num(&fixture.session(None).await, "settings_etag");
    assert_eq!(
        fixture.transition(None, "off", "shadow", Some(off)).await.0,
        StatusCode::OK
    );
    let shadow = num(&fixture.session(None).await, "settings_etag");
    let (status, error) = fixture
        .transition(None, "shadow", "enforce", Some(shadow))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"], "standing_manager_required");
    assert_eq!(
        fixture
            .transition(None, "shadow", "off", Some(shadow))
            .await
            .0,
        StatusCode::OK
    );

    let manager = fixture.manager().await;
    let manager_session = fixture.session(Some(&manager)).await;
    let etag = num(&manager_session, "settings_etag");
    assert_eq!(
        fixture
            .transition(Some(&manager), "off", "enforce", Some(etag))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        fixture
            .transition(Some(&manager), "off", "shadow", Some(etag))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .transition(Some(&manager), "shadow", "enforce", Some(etag))
            .await
            .0,
        StatusCode::CONFLICT
    );
    fixture.advance(&manager, "shadow", "enforce").await;
    let settings = fixture.session(None).await;
    let epoch = num(&settings, "settings_etag");
    let (status, _, body) = fixture
        .request(
            None,
            "POST",
            &format!("{ACTORS}/{}/disable", text(&manager_session, "actor_id")),
            Some(num(&manager_session, "actor_etag")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "last_standing_manager");
    assert!(has(&fixture.session(Some(&manager)).await, MANAGER[2]));
    let escalate = fixture.human("escalate-only");
    let actor = fixture.session(Some(&escalate)).await;
    fixture
        .assign(
            &actor,
            &fixture.create(None, "escalate-only", &[MANAGER[2]]).await,
            false,
        )
        .await;
    for human in [&manager, &escalate] {
        for target in ["shadow", "off"] {
            assert_eq!(
                fixture
                    .transition(Some(human), "enforce", target, Some(epoch))
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
        }
    }
    assert_eq!(
        fixture
            .transition(None, "enforce", "shadow", Some(epoch))
            .await
            .0,
        StatusCode::OK
    );
    let settings = fixture.session(None).await;
    assert_eq!(settings["mode"], "shadow");
    assert_eq!(
        fixture
            .transition(None, "shadow", "off", Some(num(&settings, "settings_etag")))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .server
            .storage
            .rbac_snapshot()
            .await
            .unwrap()
            .settings
            .mode,
        RbacMode::Off
    );
    assert!(!has(&settings, "rbac_settings:update"));
}

#[tokio::test]
async fn m_boot_enroll_concurrent_first_sight_disable_and_kind_stick() {
    let fixture = RbacTest::new().await;
    fixture.set_viewer_default().await;
    let alice = fixture.human("alice");
    let (first, concurrent) =
        tokio::join!(fixture.session(Some(&alice)), fixture.session(Some(&alice)));
    assert_eq!(first["actor_id"], concurrent["actor_id"]);
    assert_eq!(first["actor_etag"], concurrent["actor_etag"]);
    assert!(has(&first, "usage:read"));
    assert!(!has(&first, MANAGER[0]));
    assert_eq!(
        fixture
            .request(Some(&alice), "GET", ROLES, None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let manager = fixture.manager().await;
    let renamed = fixture.jwt.token(
        "alice",
        Some("new-email@example.com"),
        None,
        json!(ACCESS_AUDIENCE),
        unix_secs() + 300,
    );
    let session = fixture.session(Some(&renamed)).await;
    assert_eq!(session["actor_id"], first["actor_id"]);
    assert_eq!(session["email"], "new-email@example.com");
    let bob = fixture.human("bob");
    assert_ne!(
        fixture.session(Some(&bob)).await["actor_id"],
        first["actor_id"]
    );
    let reclassified = fixture.service("alice");
    assert_eq!(
        fixture
            .request(Some(&reclassified), "GET", SESSION, None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    fixture.enter_enforce(&manager).await;
    assert_eq!(
        fixture
            .request(Some(&reclassified), "GET", SESSION, None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let (status, _, disabled) = fixture
        .request(
            None,
            "POST",
            &format!("{ACTORS}/{}/disable", text(&first, "actor_id")),
            Some(num(&first, "actor_etag")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{disabled}");
    let state = fixture.server.storage.rbac_snapshot().await.unwrap();
    let alice_record = state
        .actors
        .iter()
        .find(|a| a.id == text(&first, "actor_id"))
        .unwrap();
    assert_eq!(
        alice_record.email.as_deref(),
        Some("same-email@example.com")
    );
    assert!(alice_record.disabled_at_unix_secs.is_some());
    assert!(
        !state
            .bindings
            .iter()
            .any(|binding| binding.actor_id == alice_record.id)
    );
    assert_eq!(
        fixture
            .request(Some(&renamed), "GET", SESSION, None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, _, body) = fixture
        .request(
            None,
            "POST",
            &format!("{ACTORS}/{}/enable", text(&first, "actor_id")),
            Some(num(&disabled, "etag")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fixture.session(Some(&renamed)).await["permissions"],
        json!([])
    );
    let service = fixture.session(Some(&fixture.service("service-id"))).await;
    assert_eq!(service["kind"], "service");
    assert_eq!(service["permissions"], json!([]));
    assert!(fixture.session(None).await["actor_id"].is_null());
    assert_eq!(
        fixture
            .server
            .storage
            .rbac_snapshot()
            .await
            .unwrap()
            .actors
            .len(),
        4
    );
    let (_, _, audit) = fixture.server.client.get("/admin/v1/audit").await;
    assert!(
        audit["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["admin_action"] == "rbac_binding_replace_builtin"
                && row["actor_kind"] == "break_glass"
                && row["actor_authority"] == "static-token"
                && row["actor_subject"] == "test-static-token"
                && row["actor_email"].is_null())
    );
    assert!(has(&fixture.session(Some(&manager)).await, MANAGER[0]));
}

#[tokio::test]
async fn m_session_resolves_only_current_grants_and_rejects_bad_credentials_first() {
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    fixture.set_viewer_default().await;
    let alice = fixture.human("alice");
    let _ = fixture.session(Some(&alice)).await;
    let etag = num(&fixture.session(None).await, "settings_etag");
    assert_eq!(
        fixture
            .request(None, "DELETE", DEFAULT, Some(etag), None)
            .await
            .0,
        StatusCode::OK
    );
    let bob = fixture.human("bob");
    fixture.enter_enforce(&manager).await;
    assert_eq!(
        fixture.server.client.get_without_auth(SESSION).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .request(Some("invalid-jwt"), "GET", SESSION, None, None)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let unadmitted = fixture.human("dual-credentials");
    assert_eq!(
        fixture
            .server
            .client
            .json("GET", SESSION, None, &[(ACCESS_HEADER, &unadmitted)])
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        fixture
            .server
            .client
            .json_without_bearer(
                "GET",
                SESSION,
                None,
                &[
                    ("authorization", "Bearer wrong-token"),
                    (ACCESS_HEADER, &unadmitted)
                ]
            )
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (status, headers, viewer) = fixture
        .server
        .client
        .json_without_bearer(
            "GET",
            SESSION,
            None,
            &[(ACCESS_HEADER, &alice), ("if-none-match", "*")],
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(viewer["catalog_epoch"], CATALOG_EPOCH);
    assert_eq!(viewer["mode"], "enforce");
    assert_eq!(viewer["permissions"].as_array().unwrap().len(), 7);
    assert!(!has(&viewer, "plugins:upload"));
    assert_eq!(fixture.session(Some(&bob)).await["permissions"], json!([]));
    let token = fixture.session(None).await;
    assert!(token["actor_id"].is_null());
    assert_eq!(token["permissions"].as_array().unwrap().len(), 51);
    assert_eq!(
        fixture
            .server
            .storage
            .rbac_snapshot()
            .await
            .unwrap()
            .actors
            .len(),
        3
    );
    let (_, _, audit) = fixture.server.client.get("/admin/v1/audit").await;
    for reason in [
        "missing_credentials",
        "cf_access_invalid_token",
        "ambiguous_actor",
        "static_token_mismatch",
    ] {
        assert!(
            audit["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["admin_action"] == "auth_rejected"
                    && row["route"] == SESSION
                    && row["payload"]["reason"] == reason),
            "missing {reason}"
        );
    }
    assert!(!audit.to_string().contains(&unadmitted));
}

#[tokio::test]
async fn m_dest_esc_create_full_possession_and_create_does_not_require_read() {
    let fixture = RbacTest::new().await;
    let editor = fixture.human("editor");
    let editor_session = fixture.session(Some(&editor)).await;
    let allowed = fixture
        .create(None, "editor", &[MANAGER[0], MANAGER[1], "plugins:read"])
        .await;
    fixture.assign(&editor_session, &allowed, false).await;
    let escalate = fixture.human("escalate");
    let actor = fixture.session(Some(&escalate)).await;
    fixture
        .assign(
            &actor,
            &fixture.create(None, "escalate", &[MANAGER[2]]).await,
            false,
        )
        .await;
    let target = fixture
        .create(None, "restricted", &["plugins:upload"])
        .await;
    let target_id = text(&target, "id");
    let path = format!("{ROLES}/{target_id}");
    let bind_path = format!("{ACTORS}/{}/bindings", text(&actor, "actor_id"));
    for caller in [&editor, &escalate] {
        let (status, _, _) = fixture
            .request(
                Some(caller),
                "PUT",
                &path,
                Some(num(&target, "etag")),
                Some(json!({"permissions":["plugins:upload","plugins:read"]})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) = fixture
            .request(
                Some(caller),
                "POST",
                &bind_path,
                Some(num(&fixture.session(Some(&escalate)).await, "actor_etag")),
                Some(json!({"role_id":target_id,"role_etag":target["etag"]})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    assert_eq!(
        fixture
            .request(
                Some(&escalate),
                "DELETE",
                &path,
                Some(num(&target, "etag")),
                None
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        fixture
            .request(
                Some(&editor),
                "PUT",
                &path,
                Some(num(&target, "etag")),
                Some(json!({"permissions":["not_a_permission"]}))
            )
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fixture.role(target_id).await["permissions"],
        json!(["plugins:upload"])
    );
    let (status, _, body) = fixture
        .request(
            Some(&editor),
            "PUT",
            &path,
            Some(num(&target, "etag")),
            Some(json!({"permissions":["plugins:read"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fixture
            .request(
                Some(&editor),
                "PUT",
                &path,
                Some(num(&body, "etag")),
                Some(json!({"permissions":["plugins:read","plugins:upload"]}))
            )
            .await
            .0,
        StatusCode::FORBIDDEN
    );

    let manager_no_read = fixture.create(None, "manager-without-read", &MANAGER).await;
    fixture
        .assign(
            &fixture.session(Some(&editor)).await,
            &manager_no_read,
            false,
        )
        .await;
    assert_eq!(
        fixture
            .request(Some(&editor), "GET", ROLES, None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let actor = fixture.session(Some(&editor)).await;
    let recover = fixture
        .create(Some(&editor), "recovery", &["plugins:read"])
        .await;
    let snapshot = fixture.server.storage.rbac_snapshot().await.unwrap();
    assert!(
        !snapshot
            .bindings
            .iter()
            .any(|b| b.role_id == text(&recover, "id"))
    );
    let bind = format!("{ACTORS}/{}/bindings", text(&actor, "actor_id"));
    let payload = json!({"role_id":recover["id"],"role_etag":recover["etag"]});
    assert_eq!(
        fixture
            .request(
                Some(&editor),
                "POST",
                &bind,
                Some(num(&actor, "actor_etag")),
                Some(payload.clone())
            )
            .await
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        fixture
            .request(
                Some(&editor),
                "POST",
                &bind,
                Some(num(&actor, "actor_etag")),
                Some(payload)
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn m_cas_one_path_edits_keep_only_intended_live_grants() {
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    fixture.set_viewer_default().await;
    let alice = fixture.human("alice");
    let bob = fixture.human("bob");
    let first = fixture.session(Some(&alice)).await;
    let second = fixture.session(Some(&bob)).await;
    let shared = fixture.create(None, "shared", &["upstreams:delete"]).await;
    let independent = fixture
        .create(None, "independent", &["upstreams:delete"])
        .await;
    fixture.assign(&first, &shared, false).await;
    fixture.assign(&second, &shared, false).await;
    fixture
        .assign(&fixture.session(Some(&alice)).await, &independent, false)
        .await;
    let alice_before = fixture.session(Some(&alice)).await;
    let admin = fixture.role(ADMIN).await;
    let viewer = fixture.role(VIEWER).await;
    let new_binding = fixture.assign(&alice_before, &admin, true).await;
    let unbind = format!(
        "{ACTORS}/{}/bindings/{}",
        text(&alice_before, "actor_id"),
        text(&new_binding, "binding_id")
    );
    assert_eq!(
        fixture
            .request(
                None,
                "DELETE",
                &unbind,
                Some(num(&alice_before, "actor_etag")),
                None
            )
            .await
            .0,
        StatusCode::CONFLICT
    );
    let alice_as_admin = fixture.session(Some(&alice)).await;
    assert!(has(&alice_as_admin, "plugins:upload"));
    fixture.assign(&alice_as_admin, &viewer, true).await;
    assert!(!has(&fixture.session(Some(&alice)).await, "plugins:upload"));
    let role_path = format!("{ROLES}/{}", text(&shared, "id"));
    let edit = json!({"permissions":["plugins:read"]});
    assert_eq!(
        fixture
            .request(Some(&manager), "PUT", &role_path, None, Some(edit.clone()))
            .await
            .0,
        StatusCode::PRECONDITION_REQUIRED
    );
    let initial_etag = num(&shared, "etag");
    assert_eq!(
        fixture
            .request(
                Some(&manager),
                "PUT",
                &role_path,
                Some(initial_etag),
                Some(edit)
            )
            .await
            .0,
        StatusCode::OK
    );
    let (status, _, conflict) = fixture
        .request(
            Some(&manager),
            "PUT",
            &role_path,
            Some(initial_etag),
            Some(json!({"permissions":["status:read"]})),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(conflict["error"], "stale_etag");
    assert!(conflict.get("permissions").is_none());
    assert_eq!(
        fixture.role(text(&shared, "id")).await["permissions"],
        json!(["plugins:read"])
    );
    assert!(has(
        &fixture.session(Some(&alice)).await,
        "upstreams:delete"
    ));
    assert!(!has(&fixture.session(Some(&bob)).await, "upstreams:delete"));
    let (_, _, actors) = fixture.request(None, "GET", ACTORS, None, None).await;
    let holder = actors["actors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["actor"]["id"] == first["actor_id"])
        .unwrap();
    let bindings = holder["bindings"].as_array().unwrap();
    assert_eq!(bindings.len(), 3);
    assert!(bindings.iter().any(|b| b["role_id"] == independent["id"]));
    assert!(bindings.iter().any(|b| b["role_id"] == VIEWER));
    assert!(!bindings.iter().any(|b| b["role_id"] == ADMIN));
    let (_, _, audit) = fixture.server.client.get("/admin/v1/audit").await;
    let changes: Vec<_> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| {
            row["admin_action"] == "rbac_role_save" && row["payload"]["role_id"] == shared["id"]
        })
        .collect();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0]["payload"]["before"]["permissions"],
        json!(["upstreams:delete"])
    );
    assert_eq!(
        changes[0]["payload"]["after"]["permissions"],
        json!(["plugins:read"])
    );
}

#[tokio::test]
async fn m_aud_role_save_and_binding_roll_back_if_their_audit_cannot_commit() {
    let fixture = RbacTest::new().await;
    let human = fixture.human("holder");
    let actor = fixture.session(Some(&human)).await;
    let role = fixture.create(None, "auditable", &["plugins:read"]).await;
    let committed = fixture.server.storage.rbac_snapshot().await.unwrap();
    sqlx::query(
        "CREATE TRIGGER reject_policy_audit BEFORE INSERT ON audit_log_v1 \
         WHEN NEW.admin_action IN ('rbac_role_save', 'rbac_binding_create') \
         BEGIN SELECT RAISE(ABORT, 'test audit failure'); END",
    )
    .execute(fixture.server.storage.pool())
    .await
    .unwrap();

    let path = format!("{ROLES}/{}", text(&role, "id"));
    let (status, _, _) = fixture
        .request(
            None,
            "PUT",
            &path,
            Some(num(&role, "etag")),
            Some(json!({"permissions": ["plugins:upload"]})),
        )
        .await;
    assert!(!status.is_success());
    let path = format!("{ACTORS}/{}/bindings", text(&actor, "actor_id"));
    let (status, _, _) = fixture
        .request(
            None,
            "POST",
            &path,
            Some(num(&actor, "actor_etag")),
            Some(json!({"role_id": role["id"], "role_etag": role["etag"]})),
        )
        .await;
    assert!(!status.is_success());
    assert_eq!(
        fixture.server.storage.rbac_snapshot().await.unwrap(),
        committed
    );
    assert_eq!(
        fixture.session(Some(&human)).await["permissions"],
        json!([])
    );
}

async fn stage(
    fixture: &RbacTest,
    role_id: &str,
    adopted: Option<Vec<String>>,
    pending: Vec<String>,
) {
    // Simulate a prior release with a smaller adopted list and the current staged proposal.
    fixture
        .server
        .storage
        .rbac_write(
            &|_| {
                let mut ops = Vec::new();
                if let Some(permissions) = &adopted {
                    ops.push(RbacWriteOp::ReplaceRole {
                        role_id: role_id.into(),
                        name: None,
                        permissions: Some(permissions.clone()),
                    });
                }
                ops.push(RbacWriteOp::SetPending {
                    role_id: role_id.into(),
                    proposal: Some(RbacPendingProposal {
                        release: "qa-release".into(),
                        epoch: CATALOG_EPOCH,
                        permissions: pending.clone(),
                    }),
                });
                Ok(RbacWritePlan {
                    ops,
                    audit: Vec::new(),
                })
            },
            unix_secs(),
        )
        .await
        .unwrap()
        .unwrap();
}

async fn apply(
    fixture: &RbacTest,
    token: Option<&str>,
    id: &str,
    etag: u64,
    epoch: u64,
) -> (StatusCode, Value) {
    let (status, _, body) = fixture
        .request(
            token,
            "POST",
            &format!("{ROLES}/{id}/apply"),
            Some(etag),
            Some(json!({"release":"qa-release","epoch":epoch})),
        )
        .await;
    (status, body)
}

#[tokio::test]
async fn m_rel_drop_apply_additions_and_removals_for_every_live_holder() {
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    let alice = fixture.human("alice");
    fixture
        .assign(
            &fixture.session(Some(&alice)).await,
            &fixture.role(ADMIN).await,
            false,
        )
        .await;
    let full: Vec<String> =
        serde_json::from_value(fixture.role(ADMIN).await["permissions"].clone()).unwrap();
    let old_list = full
        .iter()
        .filter(|name| name.as_str() != "status:read")
        .cloned()
        .collect();
    fixture.enter_enforce(&manager).await;
    stage(&fixture, ADMIN, Some(old_list), full).await;
    let bob = fixture.human("bob");
    fixture
        .assign(
            &fixture.session(Some(&bob)).await,
            &fixture.role(ADMIN).await,
            false,
        )
        .await;
    let (_, _, proposal) = fixture
        .request(
            None,
            "GET",
            &format!("{ROLES}/{ADMIN}/proposal"),
            None,
            None,
        )
        .await;
    assert_eq!(proposal["proposal"]["additions"], json!(["status:read"]));
    for token in [&alice, &bob, &manager] {
        assert_eq!(
            fixture
                .request(Some(token), "GET", "/admin/v1/status", None, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert!(!has(&fixture.session(Some(token)).await, "status:read"));
    }
    let etag = num(&proposal, "etag");
    assert_eq!(
        apply(
            &fixture,
            Some(&manager),
            ADMIN,
            etag,
            CATALOG_EPOCH.saturating_sub(1)
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    sqlx::query("CREATE TRIGGER reject_apply_audit BEFORE INSERT ON audit_log_v1 WHEN NEW.admin_action = 'rbac_builtin_apply' BEGIN SELECT RAISE(ABORT, 'test audit failure'); END").execute(fixture.server.storage.pool()).await.unwrap();
    let (status, _) = apply(&fixture, Some(&manager), ADMIN, etag, CATALOG_EPOCH).await;
    assert!(!status.is_success());
    assert!(!has(&fixture.session(Some(&alice)).await, "status:read"));
    assert_eq!(fixture.role(ADMIN).await["etag"], etag);
    sqlx::query("DROP TRIGGER reject_apply_audit")
        .execute(fixture.server.storage.pool())
        .await
        .unwrap();
    assert_eq!(
        apply(&fixture, Some(&manager), ADMIN, etag, CATALOG_EPOCH)
            .await
            .0,
        StatusCode::OK
    );
    for token in [&alice, &bob, &manager] {
        assert_eq!(
            fixture
                .request(Some(token), "GET", "/admin/v1/status", None, None)
                .await
                .0,
            StatusCode::OK
        );
    }
    let dave = fixture.human("dave");
    fixture
        .assign(
            &fixture.session(Some(&dave)).await,
            &fixture.role(ADMIN).await,
            false,
        )
        .await;
    assert!(has(&fixture.session(Some(&dave)).await, "status:read"));

    let viewer = fixture.role(VIEWER).await;
    let viewer_list: Vec<String> = serde_json::from_value(viewer["permissions"].clone()).unwrap();
    let after = viewer_list
        .into_iter()
        .filter(|name| name != "request_events:list")
        .collect();
    let carol = fixture.human("carol");
    fixture
        .assign(&fixture.session(Some(&carol)).await, &viewer, false)
        .await;
    stage(&fixture, VIEWER, None, after).await;
    let erin = fixture.human("erin");
    let viewer = fixture.role(VIEWER).await;
    fixture
        .assign(&fixture.session(Some(&erin)).await, &viewer, false)
        .await;
    for token in [&carol, &erin] {
        assert_eq!(
            fixture
                .request(Some(token), "GET", "/admin/v1/events/recent", None, None)
                .await
                .0,
            StatusCode::OK
        );
    }
    assert_eq!(
        apply(
            &fixture,
            Some(&manager),
            VIEWER,
            num(&viewer, "etag"),
            CATALOG_EPOCH
        )
        .await
        .0,
        StatusCode::OK
    );
    for token in [&carol, &erin] {
        assert_eq!(
            fixture
                .request(Some(token), "GET", "/admin/v1/events/recent", None, None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
}

#[tokio::test]
async fn m_def_any_live_role_can_be_default_and_blocks_delete_until_cleared() {
    let fixture = RbacTest::new().await;
    let developer = fixture
        .create(None, "developer", &["usage:read", "plugins:upload"])
        .await;
    let dev_id = developer["id"].as_str().unwrap();

    // Custom role (including starred permissions) can be set as default.
    let etag = num(&fixture.session(None).await, "settings_etag");
    assert_eq!(
        fixture
            .request(
                None,
                "PUT",
                DEFAULT,
                Some(etag),
                Some(json!({"role_id": dev_id, "role_etag": developer["etag"]}))
            )
            .await
            .0,
        StatusCode::OK
    );
    let (_, _, settings) = fixture.request(None, "GET", SETTINGS, None, None).await;
    assert_eq!(settings["default_role_id"], dev_id);

    // Newly enrolled human receives the custom default; service does not.
    let new_human = fixture.human("dev-human");
    assert!(has(
        &fixture.session(Some(&new_human)).await,
        "plugins:upload"
    ));
    assert_eq!(
        fixture.session(Some(&fixture.service("dev-service"))).await["permissions"],
        json!([])
    );

    // Deleting the active default role is rejected until default is cleared/changed.
    let (status, _, error) = fixture
        .request(
            None,
            "DELETE",
            &format!("{ROLES}/{dev_id}"),
            Some(num(&developer, "etag")),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"], "clear_default_role_first");

    // Built-in Admin can also be set as default, and deleting developer then succeeds.
    let admin_role = fixture.role(ADMIN).await;
    let etag = num(&fixture.session(None).await, "settings_etag");
    assert_eq!(
        fixture
            .request(
                None,
                "PUT",
                DEFAULT,
                Some(etag),
                Some(json!({"role_id": ADMIN, "role_etag": admin_role["etag"]}))
            )
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fixture
            .request(
                None,
                "DELETE",
                &format!("{ROLES}/{dev_id}"),
                Some(num(&developer, "etag")),
                None,
            )
            .await
            .0,
        StatusCode::NO_CONTENT
    );

    // Applying a Viewer proposal while Viewer is default succeeds without clearing default.
    fixture.set_viewer_default().await;
    let viewer = fixture.human("viewer");
    let _ = fixture.session(Some(&viewer)).await;
    stage(&fixture, VIEWER, None, vec!["plugins:upload".into()]).await;
    let (_, _, proposal) = fixture
        .request(
            None,
            "GET",
            &format!("{ROLES}/{VIEWER}/proposal"),
            None,
            None,
        )
        .await;
    assert_eq!(proposal["proposal"]["requires_clear_default"], false);
    assert_eq!(
        apply(
            &fixture,
            None,
            VIEWER,
            num(&proposal, "etag"),
            CATALOG_EPOCH
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(has(&fixture.session(Some(&viewer)).await, "plugins:upload"));
    assert!(has(
        &fixture.session(Some(&fixture.human("later-human"))).await,
        "plugins:upload"
    ));
    assert_eq!(
        fixture
            .session(Some(&fixture.service("later-service")))
            .await["permissions"],
        json!([])
    );
}

#[tokio::test]
async fn m_fp_and_fail_bad_fingerprint_or_policy_read_never_fall_through_off_mode() {
    let fixture = RbacTest::new().await;
    let human = fixture.human("reader");
    assert_eq!(
        fixture
            .request(Some(&human), "GET", "/admin/v1/status", None, None)
            .await
            .0,
        StatusCode::OK
    );
    let snapshot = fixture.server.storage.rbac_snapshot().await.unwrap();
    let mut config = crate::admin_test_common::with_default_admin_profile(Config::default());
    let state = test_state(config.clone(), Some(fixture.server.storage.clone()));
    let drifted = reconcile_startup(
        fixture.server.storage.as_ref(),
        &config.admin.auth,
        unix_secs(),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        drifted.contains(
            snapshot
                .settings
                .admission_profile_fingerprint
                .as_deref()
                .unwrap()
        )
    );
    assert!(drifted.contains(&format!("settings etag {}", snapshot.settings.etag)));
    assert_eq!(
        authed_json(app(state), "GET", "/admin/v1/status", None)
            .await
            .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        fixture
            .server
            .storage
            .rbac_snapshot()
            .await
            .unwrap()
            .settings,
        snapshot.settings
    );
    config.admin.auth.providers.clear();
    reconcile_startup(
        fixture.server.storage.as_ref(),
        &config.admin.auth,
        unix_secs(),
    )
    .await
    .unwrap();
    assert_eq!(
        fixture
            .server
            .storage
            .rbac_snapshot()
            .await
            .unwrap()
            .settings,
        snapshot.settings
    );

    sqlx::query("ALTER TABLE rbac_role_permissions RENAME TO test_unavailable_permissions")
        .execute(fixture.server.storage.pool())
        .await
        .unwrap();
    assert!(
        fixture
            .request(Some(&human), "GET", "/admin/v1/status", None, None)
            .await
            .0
            .is_server_error()
    );
    // Liveness is outside the policy. Break-glass can read settings alone, but a policy mutation still fails closed.
    assert_eq!(
        fixture
            .server
            .client
            .get_without_auth("/admin/health")
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fixture.request(None, "GET", SESSION, None, None).await.0,
        StatusCode::OK
    );
    assert!(
        fixture
            .request(
                None,
                "POST",
                ROLES,
                None,
                Some(json!({"key":"never-created","name":"never-created","permissions":[]}))
            )
            .await
            .0
            .is_server_error()
    );
    sqlx::query("ALTER TABLE test_unavailable_permissions RENAME TO rbac_role_permissions")
        .execute(fixture.server.storage.pool())
        .await
        .unwrap();
    assert_eq!(
        fixture.server.storage.rbac_snapshot().await.unwrap(),
        snapshot
    );

    // A static-only database is a different, intentionally initialized profile.
    let static_only = spawn_admin_server().await;
    let (_, _, session) = static_only.client.get(SESSION).await;
    assert_eq!(session["mode"], "off");
    assert!(session["actor_id"].is_null());
}

#[tokio::test]
async fn m_epoch_running_old_reader_cannot_enroll_or_write_after_epoch_advances() {
    let fixture = RbacTest::new().await;
    let manager = fixture.manager().await;
    fixture.enter_enforce(&manager).await;
    fixture
        .server
        .storage
        .rbac_write(
            &|_| {
                Ok(RbacWritePlan {
                    ops: vec![RbacWriteOp::UpdateSettings {
                        mode: None,
                        default_role_id: None,
                        catalog_epoch: Some(CATALOG_EPOCH + 1),
                        admission_profile_fingerprint: None,
                    }],
                    audit: Vec::new(),
                })
            },
            unix_secs(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fixture
            .request(Some(&manager), "GET", "/admin/v1/status", None, None)
            .await
            .0,
        StatusCode::OK
    );
    let unseen = fixture.human("after-upgrade");
    let session = fixture.session(Some(&unseen)).await;
    assert_eq!(session["catalog_epoch"], CATALOG_EPOCH + 1);
    assert!(session["actor_id"].is_null());
    assert_eq!(session["permissions"], json!([]));
    assert_eq!(
        fixture
            .request(Some(&unseen), "GET", "/admin/v1/status", None, None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let before = fixture.server.storage.rbac_snapshot().await.unwrap();
    let (status, error) = fixture
        .transition(None, "enforce", "off", Some(before.settings.etag))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(error["error"], "rbac_catalog_epoch_mismatch");
    assert_eq!(
        fixture.server.storage.rbac_snapshot().await.unwrap(),
        before
    );
}
