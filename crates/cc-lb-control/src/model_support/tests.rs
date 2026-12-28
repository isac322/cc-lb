use super::*;
use serde_json::json;

#[test]
fn location_rejections_stay_per_surface_and_bounded() {
    let support = ModelSupport::default();
    let record = UpstreamRecord {
        kind: UpstreamKind::VertexCredential,
        ..Default::default()
    };
    let assess = |model: &str, surface| {
        support.assess_locations(&record, ["global", "us"].into_iter(), model, surface, 100)
    };
    support.observe_location_rejection(&record, "global", "m", LocationOperation::Live, 100);
    assert_eq!(
        assess("m", LocationOperation::Live),
        [LocationSupport::Rejected, LocationSupport::Possible]
    );
    assert_eq!(
        assess("m", LocationOperation::Generate),
        [LocationSupport::Possible; 2]
    );
    assert_eq!(
        support.assess(&record, "m", "/v1beta/models", None, 100),
        None,
        "one location never disqualifies the upstream"
    );

    // Callers choose model names; the newest evidence survives a flood.
    for index in 0..1000 {
        support.observe_location_rejection(
            &record,
            "global",
            &format!("flood-{index}"),
            LocationOperation::Generate,
            100,
        );
    }
    assert_eq!(
        assess("flood-999", LocationOperation::Generate)[0],
        LocationSupport::Rejected
    );
    assert_eq!(
        assess("flood-0", LocationOperation::Generate)[0],
        LocationSupport::Possible
    );
}

#[test]
fn an_unexpected_catalog_entry_is_not_evidence() {
    assert!(parse_vertex_catalog(&json!({"publisherModels": []})).is_some());
    for body in [
        json!({}),
        json!({"publisherModels": [{"name": "models/a"}]}),
        json!({"publisherModels": [{"name": "publishers/google/models/a"}, {}]}),
    ] {
        assert!(parse_vertex_catalog(&body).is_none(), "{body}");
    }
}

#[test]
fn scope_rotation_expiry_and_delayed_clear_are_fenced() {
    let support = ModelSupport::default();
    let mut key = UpstreamRecord {
        credential_mode: CredentialMode::Wif,
        kind: UpstreamKind::OpenaiApiKey,
        ..Default::default()
    };
    let path = "/v1/images/generations";
    let original = support.register_grant_source(&key);
    original.observe(&["api.model.read".into()], 20);
    assert!(support.scope_denies(&key, path, 19));
    assert!(!support.scope_denies(&key, "/v1/models", 19));
    assert!(!support.scope_denies(&key, path, 20));
    key.revision += 1;
    assert!(support.scope_denies(&key, path, 19));
    key.wif_auth_revision += 1;
    assert!(!support.scope_denies(&key, path, 19));
    let retired = support.register_grant_source(&key);
    let current = support.register_grant_source(&key);
    current.observe(&["api.model.read".into()], 30);
    original.observe(&[], 0);
    retired.observe(&["api.model.request".into()], 40);
    assert!(support.scope_denies(&key, path, 25));
    current.observe(&["api.model.request".into()], 30);
    assert!(!support.scope_denies(&key, path, 25));
    assert!(support.scope_denies(&key, "/v1/models", 25));
    current.observe(&[], 0);
    assert!(!support.scope_denies(&key, "/v1/models", 25));
}

#[test]
fn explicit_rejection_is_bounded_by_operation_and_token_generation() {
    let support = ModelSupport::default();
    let mut account = UpstreamRecord {
        kind: UpstreamKind::OpenaiOauth,
        ..Default::default()
    };
    let path = "/v1/responses";
    for error in [
        json!({"code":"insufficient_quota"}),
        json!({"code":"model_not_found","param":"tools[0].model"}),
        json!({"type":"permission_denied"}),
    ] {
        support.observe_error(&account, "m", path, &error, 10);
        assert_eq!(support.assess(&account, "m", path, None, 11), None);
    }
    support.observe_error(
        &account,
        "m",
        path,
        &json!({"code":"model_not_found","param":"model"}),
        10,
    );
    assert_eq!(
        support.assess(&account, "m", path, None, 11),
        Some(Support::Unsupported)
    );
    assert_eq!(
        support.assess(&account, "m", "/v1/chat/completions", None, 11),
        None
    );
    assert_eq!(support.assess(&account, "m", path, None, 10 + TTL), None);
    account.oauth_token_generation += 1;
    assert_eq!(support.assess(&account, "m", path, None, 11), None);
}

#[test]
fn xai_key_acl_never_grants_access_over_a_blocked_team() {
    let support = ModelSupport::default();
    let key = UpstreamRecord {
        kind: UpstreamKind::XaiApiKey,
        ..Default::default()
    };
    let assess = |model, now| support.assess(&key, model, "/v1/responses", None, now);
    support.observe_xai_acl(
        &key,
        &json!({"acls":["api-key:model:m","api-key:endpoint:*"]}),
        10,
    );
    assert_eq!(assess("m", 10), None);
    assert_eq!(assess("other", 10), Some(Support::Unsupported));
    support.observe_catalog(&key, &json!({"data":[{"id":"m","aliases":["alias"]}]}), 11);
    assert_ne!(assess("alias", 11), Some(Support::Unsupported));
    support.observe_xai_acl(
        &key,
        &json!({"acls":["api-key:model:*","api-key:endpoint:*"],"team_blocked":true}),
        20,
    );
    assert_eq!(assess("m", 20), Some(Support::Unsupported));
    assert_eq!(assess("m", 20 + TTL), None);
}
