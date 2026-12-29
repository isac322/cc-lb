use async_trait::async_trait;
use axum::{Router, body::Body, http::HeaderMap};
use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig, Config};
use cc_lb_storage_api::{
    AuditQueryScope, AuditStore, MetaStore, RBAC_BUILTIN_ADMIN_ID, RbacStore as _,
};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;

use super::*;
use crate::auth::{
    AdminAuthProvider, AdminAuthenticator, MAX_CONCURRENT_REJECT_AUDITS, ProviderOutcome,
    static_token::StaticTokenProvider,
};

const ISSUER: &str = "https://rbac-fixture.example";

struct HumanFixture;

#[async_trait]
impl AdminAuthProvider for HumanFixture {
    fn id(&self) -> &str {
        "fixture"
    }

    async fn authenticate(&self, headers: &HeaderMap) -> ProviderOutcome {
        headers
            .get("x-fixture-subject")
            .and_then(|value| value.to_str().ok())
            .map_or(ProviderOutcome::NotPresent, |subject| {
                ProviderOutcome::Verified(AdminIdentity {
                    authority: ISSUER.into(),
                    subject: subject.into(),
                    kind: AdminActorKind::Human,
                    provider_id: self.id().into(),
                    email: None,
                    display_name: None,
                    groups: vec!["never-audited-claim".into()],
                    expires_at_unix_secs: None,
                    view_as_role: None,
                })
            })
    }
}

async fn call(
    app: &Router,
    caller: Option<&str>,
    method: &str,
    path: &str,
    etag: Option<&Value>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    req = match caller {
        Some(subject) => req.header("x-fixture-subject", subject),
        None => req.header("authorization", "Bearer fixture-bearer"),
    };
    if let Some(etag) = etag {
        req = req.header("if-match", etag.to_string());
    }
    let body = if let Some(value) = body {
        req = req.header("content-type", "application/json");
        Body::from(value.to_string())
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).expect("JSON response"),
    )
}

async fn drain_audit_tasks(auth: &AdminAuthenticator) {
    // Test-only barrier: permits remain held through the storage write attempt.
    let _permits = tokio::time::timeout(
        Duration::from_secs(3),
        auth.policy_audit_slots
            .acquire_many(MAX_CONCURRENT_REJECT_AUDITS as u32),
    )
    .await
    .unwrap()
    .unwrap();
}

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<cc_lb_storage_sqlite::SqliteStorage>,
    auth: Arc<AdminAuthenticator>,
    app: Router,
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let mut state = crate::routes::tests::test_state_without_storage();
    let url = format!("sqlite://{}", dir.path().join("rbac.sqlite").display());
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(&url, state.clock.clone())
            .await
            .unwrap(),
    );
    storage.initialize().await.unwrap();
    let mut config = Config::default();
    config.admin.auth = AdminAuthConfig {
        providers: vec![
            AdminAuthProviderConfig::StaticToken {
                id: "token".into(),
                token_env: "FIXTURE_SELECTOR".into(),
            },
            AdminAuthProviderConfig::CloudflareAccess {
                id: "fixture".into(),
                team_domain: ISSUER.into(),
                audiences: vec!["fixture".into()],
                header: "x-fixture-subject".into(),
            },
        ],
    };
    crate::rbac::reconcile_startup(
        storage.as_ref(),
        &config.admin.auth,
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    .unwrap();
    let auth = Arc::new(AdminAuthenticator::new(vec![
        Arc::new(StaticTokenProvider::new("token", "fixture-bearer".into())),
        Arc::new(HumanFixture),
    ]));
    state.storage = Some(storage.clone());
    state.config = Arc::new(config);
    state.admin_auth = auth.clone();
    Fixture {
        _dir: dir,
        storage,
        auth,
        app: crate::router(state),
    }
}

#[tokio::test]
async fn m_pay_aud_shadow_and_denial_never_audit_bodies_or_wait_on_storage() {
    let Fixture {
        _dir,
        storage,
        auth,
        app,
    } = fixture().await;
    let session_path = "/admin/v1/auth/session";
    let mode_path = "/admin/v1/rbac/settings/mode";
    let roles_path = "/admin/v1/rbac/roles";
    let status_path = "/admin/v1/status";
    let credential_path = "/admin/v1/openai/organization-credential";
    let (_, manager) = call(&app, Some("manager"), "GET", session_path, None, None).await;
    let binding_path = format!(
        "/admin/v1/rbac/actors/{}/bindings",
        manager["actor_id"].as_str().unwrap()
    );
    assert_eq!(
        call(
            &app,
            None,
            "POST",
            &binding_path,
            Some(&manager["actor_etag"]),
            Some(json!({"role_id":RBAC_BUILTIN_ADMIN_ID,"role_etag":0}))
        )
        .await
        .0,
        StatusCode::CREATED
    );
    let (_, observer) = call(&app, Some("observer"), "GET", session_path, None, None).await;
    for (mode, denial_count) in [("off", 1), ("shadow", 2)] {
        if mode == "shadow" {
            assert_eq!(
                call(
                    &app,
                    Some("manager"),
                    "POST",
                    mode_path,
                    Some(&observer["settings_etag"]),
                    Some(json!({"from":"off","to":"shadow"}))
                )
                .await
                .0,
                StatusCode::OK
            );
        }
        let (status, _) = call(
            &app,
            Some("observer"),
            "POST",
            roles_path,
            None,
            Some(json!({"key":"forbidden","name":"Forbidden","permissions":[]})),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mode {mode}");
        drain_audit_tasks(&auth).await;
        for (action, count) in [("authz_denied", denial_count), ("shadow_would_deny", 0)] {
            let rows = storage
                .query_recent_audit(
                    AuditQueryScope::AdminActionRoute {
                        action,
                        route: roles_path,
                    },
                    0,
                    u64::MAX,
                    10,
                    true,
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), count, "mode {mode}: {action}");
            for row in rows {
                assert_eq!(row.actor_subject.as_deref(), Some("observer"));
                assert_eq!(
                    row.payload,
                    Some(
                        json!({"method":"POST","path":roles_path,"permission":"admin_roles:write"})
                    )
                );
            }
        }
    }

    let write_lock = storage.pool().begin_with("BEGIN IMMEDIATE").await.unwrap();
    let status = tokio::time::timeout(
        Duration::from_secs(1),
        call(&app, Some("observer"), "GET", status_path, None, None),
    )
    .await
    .expect("shadow response while audit cannot write")
    .0;
    assert_eq!(status, StatusCode::OK);
    write_lock.commit().await.unwrap();
    drain_audit_tasks(&auth).await;
    let shadow_audit = storage
        .query_recent_audit(
            AuditQueryScope::AdminActionRoute {
                action: "shadow_would_deny",
                route: status_path,
            },
            0,
            u64::MAX,
            10,
            true,
        )
        .await
        .unwrap();
    let [row] = shadow_audit.as_slice() else {
        panic!("expected one would-deny audit for the allowed ordinary route");
    };
    assert_eq!(row.actor_subject.as_deref(), Some("observer"));
    assert_eq!(
        row.payload,
        Some(json!({"method":"GET","path":status_path,"permission":"status:read"}))
    );

    // An invalid key body keeps this shadow request side-effect free.
    let marker = "never-audited-credential";
    let body = json!({"admin_key": [marker]});
    let shadow = call(
        &app,
        Some("observer"),
        "PUT",
        credential_path,
        None,
        Some(body.clone()),
    )
    .await
    .0;
    assert_eq!(shadow, StatusCode::UNPROCESSABLE_ENTITY);
    let (_, settings) = call(&app, Some("manager"), "GET", session_path, None, None).await;
    assert_eq!(
        call(
            &app,
            Some("manager"),
            "POST",
            mode_path,
            Some(&settings["settings_etag"]),
            Some(json!({"from":"shadow","to":"enforce"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    let enforce = call(
        &app,
        Some("observer"),
        "PUT",
        credential_path,
        None,
        Some(body),
    )
    .await
    .0;
    assert_eq!(enforce, StatusCode::FORBIDDEN);
    drain_audit_tasks(&auth).await;
    for action in ["shadow_would_deny", "authz_denied"] {
        let rows = storage
            .query_recent_audit(
                AuditQueryScope::AdminActionRoute {
                    action,
                    route: credential_path,
                },
                0,
                u64::MAX,
                10,
                true,
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.actor_authority.as_deref(), Some(ISSUER));
        assert_eq!(row.actor_subject.as_deref(), Some("observer"));
        assert_eq!(row.actor_kind.as_deref(), Some("human"));
        assert_eq!(
            row.payload,
            Some(
                json!({"method":"PUT","path":credential_path,"permission":"openai_org_credential:update"})
            )
        );
    }

    let (_, settings) = call(&app, None, "GET", session_path, None, None).await;
    assert_eq!(
        call(
            &app,
            None,
            "POST",
            mode_path,
            Some(&settings["settings_etag"]),
            Some(json!({"from":"enforce","to":"shadow"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    sqlx::query("CREATE TRIGGER reject_authz_audit BEFORE INSERT ON audit_log_v1 WHEN NEW.admin_action IN ('shadow_would_deny','authz_denied') BEGIN SELECT RAISE(ABORT, 'test audit fault'); END").execute(storage.pool()).await.unwrap();
    assert_eq!(
        call(&app, Some("observer"), "GET", status_path, None, None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        call(
            &app,
            Some("observer"),
            "POST",
            roles_path,
            None,
            Some(json!({"key":"forbidden","name":"forbidden","permissions":[]}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    drain_audit_tasks(&auth).await;
    let roles = call(&app, None, "GET", roles_path, None, None).await.1;
    assert_eq!(roles["roles"].as_array().unwrap().len(), 2);
    let (_, _) = call(&app, None, "GET", "/admin/v1/config/editor", None, None).await;
    let (_, audit) = call(&app, None, "GET", "/admin/v1/audit", None, None).await;
    let entries = audit["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|row| row["admin_action"] == "shadow_would_deny" && row["route"] == status_path)
            .count(),
        1
    );
    assert!(
        entries
            .iter()
            .any(|row| row["admin_action"] == "config_editor_read"
                && row["actor_authority"] == "static-token"
                && row["actor_subject"] == "token"
                && row["actor_kind"] == "break_glass")
    );
    assert!(!audit.to_string().contains(marker));
    assert!(!audit.to_string().contains("never-audited-claim"));
}

#[tokio::test]
async fn unmatched_paths_and_methods_are_answered_without_a_policy_decision() {
    let Fixture {
        _dir,
        storage,
        auth,
        app,
    } = fixture().await;
    let session_path = "/admin/v1/auth/session";
    let (_, manager) = call(&app, Some("manager"), "GET", session_path, None, None).await;
    let binding_path = format!(
        "/admin/v1/rbac/actors/{}/bindings",
        manager["actor_id"].as_str().unwrap()
    );
    let (status, _) = call(
        &app,
        None,
        "POST",
        &binding_path,
        Some(&manager["actor_etag"]),
        Some(json!({"role_id":RBAC_BUILTIN_ADMIN_ID,"role_etag":0})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    for (from, mode) in [
        (None, "off"),
        (Some("off"), "shadow"),
        (Some("shadow"), "enforce"),
    ] {
        if let Some(from) = from {
            let (_, session) = call(&app, Some("manager"), "GET", session_path, None, None).await;
            let (status, _) = call(
                &app,
                Some("manager"),
                "POST",
                "/admin/v1/rbac/settings/mode",
                Some(&session["settings_etag"]),
                Some(json!({"from":from,"to":mode})),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        }
        for (method, path, expected) in [
            ("GET", "/admin/v1/not-a-route", StatusCode::NOT_FOUND),
            (
                "OPTIONS",
                "/admin/v1/status",
                StatusCode::METHOD_NOT_ALLOWED,
            ),
        ] {
            let request = axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header("x-fixture-subject", "never-enrolled")
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{mode} {method} {path}");
        }
        drain_audit_tasks(&auth).await;
        let decisions = storage
            .query_recent_audit(AuditQueryScope::All, 0, u64::MAX, 100, true)
            .await
            .unwrap()
            .into_iter()
            .filter(|row| {
                matches!(
                    row.admin_action.as_deref(),
                    Some("authz_denied" | "shadow_would_deny")
                )
            })
            .count();
        assert_eq!(decisions, 0, "mode {mode}");
        let snapshot = storage.rbac_snapshot().await.unwrap();
        assert!(
            snapshot
                .actors
                .iter()
                .all(|actor| actor.subject != "never-enrolled"),
            "mode {mode}"
        );
    }
}

async fn call_with_view_as(
    app: &Router,
    caller: Option<&str>,
    view_as: &[&str],
    method: &str,
    path: &str,
    etag: Option<&Value>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path);
    req = match caller {
        Some(subject) => req.header("x-fixture-subject", subject),
        None => req.header("authorization", "Bearer fixture-bearer"),
    };
    for value in view_as {
        req = req.header(VIEW_AS_ROLE_HEADER, *value);
    }
    if let Some(etag) = etag {
        req = req.header("if-match", etag.to_string());
    }
    let body = if let Some(value) = body {
        req = req.header("content-type", "application/json");
        Body::from(value.to_string())
    } else {
        Body::empty()
    };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).expect("JSON response"),
    )
}

#[tokio::test]
async fn view_as_role_downscopes_enforces_and_audits_without_escalation() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = crate::routes::tests::test_state_without_storage();
    let url = format!(
        "sqlite://{}",
        dir.path().join("rbac-view-as.sqlite").display()
    );
    let storage = Arc::new(
        cc_lb_storage_sqlite::open_sqlite(&url, state.clock.clone())
            .await
            .unwrap(),
    );
    storage.initialize().await.unwrap();
    let mut config = Config::default();
    config.admin.auth = AdminAuthConfig {
        providers: vec![
            AdminAuthProviderConfig::StaticToken {
                id: "token".into(),
                token_env: "FIXTURE_SELECTOR".into(),
            },
            AdminAuthProviderConfig::CloudflareAccess {
                id: "fixture".into(),
                team_domain: ISSUER.into(),
                audiences: vec!["fixture".into()],
                header: "x-fixture-subject".into(),
            },
        ],
    };
    crate::rbac::reconcile_startup(
        storage.as_ref(),
        &config.admin.auth,
        cc_lb_clock::unix_secs(state.clock.now()),
    )
    .await
    .unwrap();
    let auth = Arc::new(AdminAuthenticator::new(vec![
        Arc::new(StaticTokenProvider::new("token", "fixture-bearer".into())),
        Arc::new(HumanFixture),
    ]));
    state.config = Arc::new(config);
    state.storage = Some(storage.clone());
    state.admin_auth = auth.clone();
    let app = crate::routes::build_router(state);

    // 1. Unauthenticated request with view-as header is rejected at AuthN (401).
    let unauth_req = Request::builder()
        .method("GET")
        .uri("/admin/v1/auth/session")
        .header(VIEW_AS_ROLE_HEADER, "builtin:viewer")
        .body(Body::empty())
        .unwrap();
    let unauth_res = app.clone().oneshot(unauth_req).await.unwrap();
    assert_eq!(unauth_res.status(), StatusCode::UNAUTHORIZED);

    // Enroll three humans: alice (Admin), bob (no admin_roles:read), carol (admin_roles:read + status:read).
    let (_, alice) = call(
        &app,
        Some("alice"),
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    let (_, _bob) = call(
        &app,
        Some("bob"),
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    let (_, carol) = call(
        &app,
        Some("carol"),
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert!(alice["view_as"].is_null());

    // Bind alice to builtin:admin.
    let (_, roles_res) = call(&app, None, "GET", "/admin/v1/rbac/roles", None, None).await;
    let admin_role = roles_res["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == RBAC_BUILTIN_ADMIN_ID)
        .unwrap();
    assert_eq!(
        call(
            &app,
            None,
            "POST",
            &format!(
                "/admin/v1/rbac/actors/{}/bindings",
                alice["actor_id"].as_str().unwrap()
            ),
            Some(&alice["actor_etag"]),
            Some(json!({"role_id": RBAC_BUILTIN_ADMIN_ID, "role_etag": admin_role["etag"]})),
        )
        .await
        .0,
        StatusCode::CREATED
    );

    // Create a custom role with admin_roles:read + status:read (for carol) and one with principals:read + principals:create.
    let (status, reader_role) = call(
        &app,
        None,
        "POST",
        "/admin/v1/rbac/roles",
        None,
        Some(json!({
            "key": "role-reader",
            "name": "Role Reader",
            "permissions": ["admin_roles:read", "status:read"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(
        call(
            &app,
            None,
            "POST",
            &format!(
                "/admin/v1/rbac/actors/{}/bindings",
                carol["actor_id"].as_str().unwrap()
            ),
            Some(&carol["actor_etag"]),
            Some(json!({"role_id": reader_role["id"], "role_etag": reader_role["etag"]})),
        )
        .await
        .0,
        StatusCode::CREATED
    );

    let (status, principal_writer) = call(
        &app,
        None,
        "POST",
        "/admin/v1/rbac/roles",
        None,
        Some(json!({
            "key": "principal-writer",
            "name": "Principal Writer",
            "permissions": ["principals:read", "principals:create"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let writer_role_id = principal_writer["id"].as_str().unwrap().to_owned();

    // 2. Malformed headers -> 400 invalid_view_as_role.
    let (s, b) = call_with_view_as(
        &app,
        Some("alice"),
        &[""],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(b["error"], "invalid_view_as_role");
    let (s, b) = call_with_view_as(
        &app,
        Some("alice"),
        &[" builtin:viewer "],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(b["error"], "invalid_view_as_role");
    let (s, b) = call_with_view_as(
        &app,
        Some("alice"),
        &["builtin:viewer", "builtin:admin"],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(b["error"], "invalid_view_as_role");

    // 3. Unauthorized caller (bob lacks admin_roles:read) -> 403 even in off mode.
    let (s, _) = call_with_view_as(
        &app,
        Some("bob"),
        &["builtin:viewer"],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // 4. Unknown role ID -> 404 rbac_not_found.
    let (s, b) = call_with_view_as(
        &app,
        Some("alice"),
        &["no-such-role"],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(b["error"], "rbac_not_found");

    // 5. Escalation attempt: carol (admin_roles:read + status:read) views as builtin:admin -> gets ONLY intersection.
    let (s, carol_as_admin) = call_with_view_as(
        &app,
        Some("carol"),
        &[RBAC_BUILTIN_ADMIN_ID],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(carol_as_admin["view_as"]["role_id"], RBAC_BUILTIN_ADMIN_ID);
    let perms: Vec<&str> = carol_as_admin["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(perms, vec!["admin_roles:read", "status:read"]);
    let (s, _) = call_with_view_as(
        &app,
        Some("carol"),
        &[RBAC_BUILTIN_ADMIN_ID],
        "POST",
        "/admin/v1/principals",
        None,
        Some(json!({"name": "nope"})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // 6. Down-scoping enforces even in off mode: alice (Admin) views as builtin:viewer.
    let (s, alice_as_viewer) = call_with_view_as(
        &app,
        Some("alice"),
        &["builtin:viewer"],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        alice_as_viewer["view_as"],
        json!({"role_id": "builtin:viewer", "role_name": "Viewer", "role_kind": "builtin"})
    );
    assert!(
        !alice_as_viewer["permissions"]
            .as_array()
            .unwrap()
            .contains(&json!("principals:create"))
    );
    let (s, _) = call_with_view_as(
        &app,
        Some("alice"),
        &["builtin:viewer"],
        "POST",
        "/admin/v1/principals",
        None,
        Some(json!({"name": "blocked"})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // 7. Writes allowed under intersection + audit preserves real actor and records view_as_role.
    let (s, created) = call_with_view_as(
        &app,
        Some("alice"),
        &[&writer_role_id],
        "POST",
        "/admin/v1/principals",
        None,
        Some(json!({"name": "allowed-under-view-as", "kind": "human"})),
    )
    .await;
    assert_eq!(
        s,
        StatusCode::CREATED,
        "write permitted by role intersection: {created}"
    );

    // 8. BreakGlass down-scoping disables BreakGlass bypass & downgrade.
    let (s, bg_as_viewer) = call_with_view_as(
        &app,
        None,
        &["builtin:viewer"],
        "GET",
        "/admin/v1/auth/session",
        None,
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(bg_as_viewer["permissions"].as_array().unwrap().len(), 7);
    let (s, _) = call_with_view_as(
        &app,
        None,
        &["builtin:viewer"],
        "POST",
        "/admin/v1/principals",
        None,
        Some(json!({"name": "bg-blocked"})),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);

    // Advance mode to shadow (without view-as), then verify break-glass cannot downgrade while viewing as builtin:admin.
    let (_, settings) = call(&app, None, "GET", "/admin/v1/auth/session", None, None).await;
    assert_eq!(
        call(
            &app,
            None,
            "POST",
            "/admin/v1/rbac/settings/mode",
            Some(&settings["settings_etag"]),
            Some(json!({"from": "off", "to": "shadow"})),
        )
        .await
        .0,
        StatusCode::OK
    );
    let (_, settings) = call(&app, None, "GET", "/admin/v1/auth/session", None, None).await;
    assert_eq!(
        call_with_view_as(
            &app,
            None,
            &[RBAC_BUILTIN_ADMIN_ID],
            "POST",
            "/admin/v1/rbac/settings/mode",
            Some(&settings["settings_etag"]),
            Some(json!({"from": "shadow", "to": "off"})),
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );

    // 9. Verify audit trail preserves real actor and records view_as_role on denials and writes.
    drain_audit_tasks(&auth).await;
    let (_, audit) = call(&app, None, "GET", "/admin/v1/audit?limit=200", None, None).await;
    let entries = audit["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|row| row["admin_action"] == "authz_denied"
                && row["actor_subject"] == "alice"
                && row["payload"]["view_as_role"] == "builtin:viewer"),
        "expected alice denial audit to record view_as_role=builtin:viewer"
    );
    assert!(
        entries
            .iter()
            .any(|row| row["route"] == "/admin/v1/principals"
                && row["status"] == 201
                && row["actor_subject"] == "alice"
                && row["payload"]["view_as_role"] == writer_role_id),
        "expected alice principal create audit to record view_as_role={writer_role_id}"
    );
}
